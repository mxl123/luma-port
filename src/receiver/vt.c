#include <CoreFoundation/CoreFoundation.h>
#include <CoreMedia/CoreMedia.h>
#include <CoreVideo/CoreVideo.h>
#include <VideoToolbox/VideoToolbox.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
    const uint8_t *pixels;
    uint32_t width;
    uint32_t height;
} VtFrame;

typedef struct {
    CMVideoFormatDescriptionRef fmt;
    VTDecompressionSessionRef session;
    uint8_t *avcc;
    size_t avcc_cap;
    uint8_t *rgb;
    size_t rgb_cap;
    uint32_t width;
    uint32_t height;
    int has_frame;
    OSStatus cb_status;
} VtDecoder;

static inline uint8_t sat(int v) {
    return (uint8_t)(v < 0 ? 0 : v > 255 ? 255 : v);
}

static void vt_callback(void *refcon, void *source_refcon, OSStatus status,
                        VTDecodeInfoFlags info_flags, CVImageBufferRef image_buffer,
                        CMTime pts, CMTime duration) {
    (void)source_refcon;
    (void)info_flags;
    (void)pts;
    (void)duration;
    VtDecoder *dec = (VtDecoder *)refcon;
    if (status != noErr || !image_buffer) {
        dec->cb_status = status != noErr ? status : kVTVideoDecoderBadDataErr;
        return;
    }
    CVPixelBufferLockBaseAddress(image_buffer, kCVPixelBufferLock_ReadOnly);
    size_t w = CVPixelBufferGetWidth(image_buffer);
    size_t h = CVPixelBufferGetHeight(image_buffer);
    const uint8_t *y_plane = (const uint8_t *)CVPixelBufferGetBaseAddressOfPlane(image_buffer, 0);
    const uint8_t *uv_plane = (const uint8_t *)CVPixelBufferGetBaseAddressOfPlane(image_buffer, 1);
    size_t y_stride = CVPixelBufferGetBytesPerRowOfPlane(image_buffer, 0);
    size_t uv_stride = CVPixelBufferGetBytesPerRowOfPlane(image_buffer, 1);
    if (y_plane && uv_plane && w >= 2 && w <= 4096 && h >= 2 && h <= 4096 &&
        (w & 1) == 0 && (h & 1) == 0 && w * h <= 4096 * 2160) {
        size_t need = w * h * 3;
        if (need > dec->rgb_cap) {
            uint8_t *next = (uint8_t *)realloc(dec->rgb, need);
            if (!next) {
                CVPixelBufferUnlockBaseAddress(image_buffer, kCVPixelBufferLock_ReadOnly);
                dec->cb_status = kVTAllocationFailedErr;
                return;
            }
            dec->rgb = next;
            dec->rgb_cap = need;
        }
        // BT.601 limited range, matching OpenH264 and Windows Media Foundation.
        for (size_t y = 0; y < h; ++y) {
            const uint8_t *yy = y_plane + y * y_stride;
            const uint8_t *uv = uv_plane + (y / 2) * uv_stride;
            uint8_t *dst = dec->rgb + y * w * 3;
            for (size_t x = 0; x < w; x += 2) {
                int u = (int)uv[x] - 128;
                int v = (int)uv[x + 1] - 128;
                int rv = 409 * v;
                int guv = -100 * u - 208 * v;
                int bu = 516 * u;
                int l0 = 298 * ((int)yy[x] - 16) + 128;
                dst[0] = sat((l0 + rv) >> 8);
                dst[1] = sat((l0 + guv) >> 8);
                dst[2] = sat((l0 + bu) >> 8);
                int l1 = 298 * ((int)yy[x + 1] - 16) + 128;
                dst[3] = sat((l1 + rv) >> 8);
                dst[4] = sat((l1 + guv) >> 8);
                dst[5] = sat((l1 + bu) >> 8);
                dst += 6;
            }
        }
        dec->width = (uint32_t)w;
        dec->height = (uint32_t)h;
        dec->has_frame = 1;
        dec->cb_status = noErr;
    } else {
        dec->cb_status = kVTVideoDecoderBadDataErr;
    }
    CVPixelBufferUnlockBaseAddress(image_buffer, kCVPixelBufferLock_ReadOnly);
}

static size_t find_start_code(const uint8_t *data, size_t len, size_t from, size_t *prefix_len) {
    for (size_t i = from; i + 3 <= len; ++i) {
        if (data[i] == 0 && data[i + 1] == 0) {
            if (i + 4 <= len && data[i + 2] == 0 && data[i + 3] == 1) {
                *prefix_len = 4;
                return i;
            }
            if (data[i + 2] == 1) {
                *prefix_len = 3;
                return i;
            }
        }
    }
    *prefix_len = 0;
    return len;
}

static int vt_init_session(VtDecoder *dec, const uint8_t *const *params,
                           const size_t *sizes, size_t count) {
    if (dec->session) {
        VTDecompressionSessionInvalidate(dec->session);
        CFRelease(dec->session);
        dec->session = NULL;
    }
    if (dec->fmt) {
        CFRelease(dec->fmt);
        dec->fmt = NULL;
    }
    OSStatus st = CMVideoFormatDescriptionCreateFromH264ParameterSets(
        kCFAllocatorDefault, count, params, sizes, 4, &dec->fmt);
    if (st != noErr) {
        return (int)st;
    }

    int32_t pix_fmt = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange;
    CFNumberRef pix_num = CFNumberCreate(kCFAllocatorDefault, kCFNumberSInt32Type, &pix_fmt);
    const void *attr_keys[] = {kCVPixelBufferPixelFormatTypeKey};
    const void *attr_vals[] = {pix_num};
    CFDictionaryRef attrs = CFDictionaryCreate(
        kCFAllocatorDefault, attr_keys, attr_vals, 1,
        &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
    CFRelease(pix_num);

    const void *spec_keys[] = {
        kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder
    };
    const void *spec_vals[] = {kCFBooleanTrue};
    CFDictionaryRef spec = CFDictionaryCreate(
        kCFAllocatorDefault, spec_keys, spec_vals, 1,
        &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);

    VTDecompressionOutputCallbackRecord cb = {vt_callback, dec};
    st = VTDecompressionSessionCreate(kCFAllocatorDefault, dec->fmt, spec, attrs, &cb, &dec->session);
    CFRelease(attrs);
    CFRelease(spec);
    if (st != noErr) {
        return (int)st;
    }
    VTSessionSetProperty(dec->session, kVTDecompressionPropertyKey_RealTime, kCFBooleanTrue);
    return 0;
}

int vt_create(const uint8_t *annex_b, uint32_t len, void **out) {
    *out = NULL;
    if (!annex_b || len < 5) {
        return -1;
    }
    const uint8_t *params[16];
    size_t sizes[16];
    size_t count = 0;

    size_t pos = 0;
    size_t pref = 0;
    pos = find_start_code(annex_b, len, 0, &pref);
    while (pos < len && pref > 0 && count < 16) {
        size_t nal_start = pos + pref;
        size_t next_pref = 0;
        size_t next_pos = find_start_code(annex_b, len, nal_start, &next_pref);
        size_t nal_len = next_pos - nal_start;
        if (nal_len > 0) {
            uint8_t nal_type = annex_b[nal_start] & 0x1F;
            if (nal_type == 7 || nal_type == 8) {
                params[count] = annex_b + nal_start;
                sizes[count] = nal_len;
                count++;
            }
        }
        pos = next_pos;
        pref = next_pref;
    }
    if (count < 2) {
        return -2;
    }

    VtDecoder *dec = (VtDecoder *)calloc(1, sizeof(VtDecoder));
    if (!dec) {
        return (int)kVTAllocationFailedErr;
    }
    int st = vt_init_session(dec, params, sizes, count);
    if (st != 0) {
        if (dec->session) {
            VTDecompressionSessionInvalidate(dec->session);
            CFRelease(dec->session);
        }
        if (dec->fmt) {
            CFRelease(dec->fmt);
        }
        free(dec);
        return st;
    }
    *out = dec;
    return 0;
}

int vt_decode(void *ptr, const uint8_t *annex_b, uint32_t len, VtFrame *out) {
    VtDecoder *dec = (VtDecoder *)ptr;
    out->pixels = NULL;
    out->width = 0;
    out->height = 0;
    if (!dec || !dec->session || !annex_b || len == 0) {
        return -1;
    }

    const uint8_t *new_params[16];
    size_t new_sizes[16];
    size_t new_param_count = 0;

    size_t avcc_len = 0;
    size_t pos = 0;
    size_t pref = 0;
    pos = find_start_code(annex_b, len, 0, &pref);
    while (pos < len && pref > 0) {
        size_t nal_start = pos + pref;
        size_t next_pref = 0;
        size_t next_pos = find_start_code(annex_b, len, nal_start, &next_pref);
        size_t nal_len = next_pos - nal_start;
        if (nal_len > 0) {
            uint8_t nal_type = annex_b[nal_start] & 0x1F;
            if ((nal_type == 7 || nal_type == 8) && new_param_count < 16) {
                new_params[new_param_count] = annex_b + nal_start;
                new_sizes[new_param_count] = nal_len;
                new_param_count++;
            } else if (nal_type >= 1 && nal_type <= 5) {
                size_t need = avcc_len + 4 + nal_len;
                if (need > dec->avcc_cap) {
                    size_t cap = need < 65536 ? 65536 : need * 2;
                    uint8_t *next = (uint8_t *)realloc(dec->avcc, cap);
                    if (!next) {
                        return (int)kVTAllocationFailedErr;
                    }
                    dec->avcc = next;
                    dec->avcc_cap = cap;
                }
                dec->avcc[avcc_len] = (uint8_t)((nal_len >> 24) & 0xFF);
                dec->avcc[avcc_len + 1] = (uint8_t)((nal_len >> 16) & 0xFF);
                dec->avcc[avcc_len + 2] = (uint8_t)((nal_len >> 8) & 0xFF);
                dec->avcc[avcc_len + 3] = (uint8_t)(nal_len & 0xFF);
                memcpy(dec->avcc + avcc_len + 4, annex_b + nal_start, nal_len);
                avcc_len += 4 + nal_len;
            }
        }
        pos = next_pos;
        pref = next_pref;
    }

    if (new_param_count >= 2) {
        int st = vt_init_session(dec, new_params, new_sizes, new_param_count);
        if (st != 0) {
            return st;
        }
    }
    if (avcc_len == 0) {
        return 0;
    }

    CMBlockBufferRef block = NULL;
    OSStatus st = CMBlockBufferCreateWithMemoryBlock(
        kCFAllocatorDefault, dec->avcc, avcc_len, kCFAllocatorNull,
        NULL, 0, avcc_len, 0, &block);
    if (st != noErr || !block) {
        return (int)(st != noErr ? st : -3);
    }

    CMSampleBufferRef sample = NULL;
    const size_t sample_size = avcc_len;
    st = CMSampleBufferCreateReady(
        kCFAllocatorDefault, block, dec->fmt, 1, 0, NULL, 1, &sample_size, &sample);
    CFRelease(block);
    if (st != noErr || !sample) {
        return (int)(st != noErr ? st : -4);
    }

    dec->has_frame = 0;
    dec->cb_status = noErr;
    VTDecodeInfoFlags flags = 0;
    st = VTDecompressionSessionDecodeFrame(dec->session, sample, 0, NULL, &flags);
    CFRelease(sample);
    if (st != noErr) {
        return (int)st;
    }
    if (dec->cb_status != noErr) {
        return (int)dec->cb_status;
    }
    if (dec->has_frame) {
        out->pixels = dec->rgb;
        out->width = dec->width;
        out->height = dec->height;
    }
    return 0;
}

void vt_close(void *ptr) {
    VtDecoder *dec = (VtDecoder *)ptr;
    if (!dec) {
        return;
    }
    if (dec->session) {
        VTDecompressionSessionInvalidate(dec->session);
        CFRelease(dec->session);
    }
    if (dec->fmt) {
        CFRelease(dec->fmt);
    }
    free(dec->avcc);
    free(dec->rgb);
    free(dec);
}
