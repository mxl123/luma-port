#include <CoreFoundation/CoreFoundation.h>
#include <CoreMedia/CoreMedia.h>
#include <CoreVideo/CoreVideo.h>
#include <VideoToolbox/VideoToolbox.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#include "nv12.h"

typedef struct {
    CMVideoFormatDescriptionRef fmt;
    VTDecompressionSessionRef session;
    uint8_t *avcc;
    size_t avcc_cap;
    CVPixelBufferRef image;
    OSStatus cb_status;
} VtDecoder;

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
    // Retain only the newest complete picture. No caller-owned pointer is
    // stored in the session or passed as a frame refcon.
    if (dec->image)
        CVPixelBufferRelease(dec->image);
    dec->image = CVPixelBufferRetain(image_buffer);
}

static int vt_output(CVPixelBufferRef image, void *out) {
    if (CVPixelBufferGetPixelFormatType(image) != kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange ||
        CVPixelBufferGetPlaneCount(image) != 2 ||
        CVPixelBufferLockBaseAddress(image, kCVPixelBufferLock_ReadOnly) != kCVReturnSuccess) {
        return kVTVideoDecoderBadDataErr;
    }
    size_t w = CVPixelBufferGetWidth(image), h = CVPixelBufferGetHeight(image);
    int ok = CVPixelBufferGetHeightOfPlane(image, 0) >= h &&
             CVPixelBufferGetHeightOfPlane(image, 1) >= h / 2 &&
             luma_store_nv12(out,
                CVPixelBufferGetBaseAddressOfPlane(image, 0), CVPixelBufferGetBytesPerRowOfPlane(image, 0),
                CVPixelBufferGetBaseAddressOfPlane(image, 1), CVPixelBufferGetBytesPerRowOfPlane(image, 1),
                w, h);
    CVPixelBufferUnlockBaseAddress(image, kCVPixelBufferLock_ReadOnly);
    return ok ? 0 : kVTVideoDecoderBadDataErr;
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

static int vt_reserve(VtDecoder *dec, size_t need) {
    if (need <= dec->avcc_cap)
        return 0;
    size_t cap = need < 65536 ? 65536 : need * 2;
    uint8_t *next = (uint8_t *)realloc(dec->avcc, cap);
    if (!next)
        return (int)kVTAllocationFailedErr;
    dec->avcc = next;
    dec->avcc_cap = cap;
    return 0;
}

static int vt_submit(VtDecoder *dec, size_t avcc_len, void *out) {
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

    // Synchronous mode: no asynchronous or temporal processing flags.
    dec->cb_status = noErr;
    VTDecodeInfoFlags flags = 0;
    st = VTDecompressionSessionDecodeFrame(dec->session, sample, 0, NULL, &flags);
    CFRelease(sample);
    if (st == noErr)
        st = dec->cb_status;
    if (dec->image) {
        if (st == noErr)
            st = vt_output(dec->image, out);
        CVPixelBufferRelease(dec->image);
        dec->image = NULL;
    }
    return st;
}

int vt_decode(void *ptr, const uint8_t *data, uint32_t len, int avcc, void *out) {
    VtDecoder *dec = (VtDecoder *)ptr;
    if (!dec || !dec->session || !data || len == 0 || !out)
        return -1;
    if (avcc) {
        // The host has validated every length and excluded parameter changes.
        int st = vt_reserve(dec, len);
        if (st != 0)
            return st;
        memcpy(dec->avcc, data, len);
        return vt_submit(dec, len, out);
    }
    const uint8_t *annex_b = data;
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
                int st = vt_reserve(dec, need);
                if (st != 0)
                    return st;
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

    return vt_submit(dec, avcc_len, out);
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
    if (dec->image)
        CVPixelBufferRelease(dec->image);
    free(dec);
}
