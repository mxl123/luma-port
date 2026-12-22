#ifndef _WIN32_WINNT
#define _WIN32_WINNT 0x0a00
#endif
#include <mfapi.h>
#include <mferror.h>
#include <mfidl.h>
#include <mftransform.h>
#include <new>
#include <stdint.h>
#include <windows.h>
#include <wmcodecdsp.h>
#include <wrl/client.h>
#ifdef MF_TRACE
#include <cstdio>
#define TRACE(...) fprintf(stderr, __VA_ARGS__)
#else
#define TRACE(...) ((void)0)
#endif

using Microsoft::WRL::ComPtr;
#define CHECK(expr)                                                                                          \
    do {                                                                                                     \
        HRESULT status_ = (expr);                                                                            \
        if (FAILED(status_)) {                                                                               \
            TRACE("line %d: %s -> %08lx\n", __LINE__, #expr, status_);                                       \
            return status_;                                                                                  \
        }                                                                                                    \
    } while (0)
struct Frame {
    const BYTE *pixels;
    DWORD width, height;
};
struct Decoder {
    // Delay-load the platform so a machine without Media Feature Pack can
    // still run the application and fall back to the bundled software codec.
    HMODULE platform = nullptr;
    decltype(&MFStartup) startup = nullptr;
    decltype(&MFShutdown) shutdown = nullptr;
    decltype(&MFCreateMediaType) makeType = nullptr;
    decltype(&MFCreateSample) makeSample = nullptr;
    decltype(&MFCreateMemoryBuffer) makeBuffer = nullptr;
    ComPtr<IMFTransform> mft;
    ComPtr<IMFSample> output;
    CO_MTA_USAGE_COOKIE cookie = nullptr;
    bool started = false;
    UINT32 width = 0, height = 0, stride = 0, rows = 0, left = 0, top = 0;
    LONGLONG ts = 0;
    BYTE *rgb = nullptr;
    ~Decoder() {
        if (mft)
            mft->ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
        output.Reset();
        mft.Reset();
        if (rgb)
            HeapFree(GetProcessHeap(), 0, rgb);
        if (started)
            shutdown();
        if (platform)
            FreeLibrary(platform);
        if (cookie)
            CoDecrementMTAUsage(cookie);
    }
    HRESULT init() {
        CHECK(CoIncrementMTAUsage(&cookie));
        platform = LoadLibraryExW(L"mfplat.dll", nullptr, LOAD_LIBRARY_SEARCH_SYSTEM32);
        if (!platform)
            return HRESULT_FROM_WIN32(GetLastError());
#define LOAD(name, member)                                                                                   \
    do {                                                                                                     \
        const FARPROC address = GetProcAddress(platform, #name);                                             \
        if (!address)                                                                                        \
            return E_NOINTERFACE;                                                                            \
        static_assert(sizeof(member) == sizeof(address), "bad function pointer size");                       \
        memcpy(&member, &address, sizeof(member));                                                           \
    } while (0)
        LOAD(MFStartup, startup);
        LOAD(MFShutdown, shutdown);
        LOAD(MFCreateMediaType, makeType);
        LOAD(MFCreateSample, makeSample);
        LOAD(MFCreateMemoryBuffer, makeBuffer);
#undef LOAD
        CHECK(startup(MF_VERSION, MFSTARTUP_LITE));
        started = true;
        CHECK(CoCreateInstance(CLSID_CMSH264DecoderMFT, nullptr, CLSCTX_INPROC_SERVER, IID_PPV_ARGS(&mft)));
        ComPtr<IMFAttributes> attrs;
        CHECK(mft->GetAttributes(&attrs));
        CHECK(attrs->SetUINT32(MF_LOW_LATENCY, TRUE));
        ComPtr<IMFMediaType> in;
        CHECK(makeType(&in));
        CHECK(in->SetGUID(MF_MT_MAJOR_TYPE, MFMediaType_Video));
        CHECK(in->SetGUID(MF_MT_SUBTYPE, MFVideoFormat_H264));
        CHECK(mft->SetInputType(0, in.Get(), 0));
        CHECK(select_type());
        CHECK(mft->ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0));
        return mft->ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
    }
    // Block further access to stale buffers if format renegotiation fails.
    bool ready = false;
    HRESULT select_type() {
        ready = false;
        for (DWORD i = 0;; ++i) {
            ComPtr<IMFMediaType> t;
            CHECK(mft->GetOutputAvailableType(0, i, &t));
            GUID subtype = {};
            CHECK(t->GetGUID(MF_MT_SUBTYPE, &subtype));
            if (subtype != MFVideoFormat_NV12)
                continue;
            CHECK(mft->SetOutputType(0, t.Get(), 0));
            UINT32 w = 0, h = 0;
            CHECK(MFGetAttributeSize(t.Get(), MF_MT_FRAME_SIZE, &w, &h));
            stride = MFGetAttributeUINT32(t.Get(), MF_MT_DEFAULT_STRIDE, w);
            rows = h;
            width = w;
            height = h;
            left = 0;
            top = 0;
            MFVideoArea a = {};
            if (SUCCEEDED(t->GetBlob(MF_MT_MINIMUM_DISPLAY_APERTURE, reinterpret_cast<UINT8 *>(&a), sizeof(a),
                                     nullptr))) {
                width = a.Area.cx;
                height = a.Area.cy;
                left = a.OffsetX.value;
                top = a.OffsetY.value;
            }
            TRACE("NV12 %u x %u stride=%u aperture %u,%u %ux%u\n", w, h, stride, left, top, width, height);
            if (w > 4096 || h > 4096 || w * h > 4096 * 2160 || stride < w || stride > 8192 || !width ||
                !height || left > w || top > h || width > w - left || height > h - top ||
                ((width | height | left | top | stride | rows) & 1))
                return MF_E_INVALIDMEDIATYPE;
            MFT_OUTPUT_STREAM_INFO info = {};
            CHECK(mft->GetOutputStreamInfo(0, &info));
            TRACE("output flags=%lx size=%lu alignment=%lu\n", info.dwFlags, info.cbSize, info.cbAlignment);
            if (info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES)
                return E_NOTIMPL;
            if (info.cbSize > 64 * 1024 * 1024)
                return E_OUTOFMEMORY;
            output.Reset();
            ComPtr<IMFMediaBuffer> mem;
            CHECK(makeSample(&output));
            CHECK(makeBuffer(info.cbSize, &mem));
            CHECK(output->AddBuffer(mem.Get()));
            if (rgb)
                HeapFree(GetProcessHeap(), 0, rgb);
            rgb = static_cast<BYTE *>(HeapAlloc(GetProcessHeap(), 0, width * height * 3));
            ready = rgb != nullptr;
            return ready ? S_OK : E_OUTOFMEMORY;
        }
    }
    static BYTE sat(int v) { return (BYTE)(v < 0 ? 0 : v > 255 ? 255 : v); }
    // BT.601 limited range, matching the bundled OpenH264 conversion.
    void convert(const BYTE *nv12) {
        for (UINT32 y = 0; y < height; ++y) {
            auto yy = nv12 + (y + top) * stride + left;
            auto uv = nv12 + (rows + (y + top) / 2) * stride + left;
            auto dest = rgb + y * width * 3;
            for (UINT32 x = 0; x < width; x += 2) {
                int u = (int)uv[x] - 128, v = (int)uv[x + 1] - 128;
                for (unsigned k = 0; k < 2; ++k) {
                    int l = 298 * ((int)yy[x + k] - 16) + 128;
                    *dest++ = sat((l + 409 * v) >> 8);
                    *dest++ = sat((l - 100 * u - 208 * v) >> 8);
                    *dest++ = sat((l + 516 * u) >> 8);
                }
            }
        }
    }
    HRESULT read(Frame *frame) {
        for (int attempts = 0; attempts < 16; ++attempts) {
            MFT_OUTPUT_DATA_BUFFER b = {};
            b.pSample = output.Get();
            DWORD flags = 0;
            HRESULT hr = mft->ProcessOutput(0, 1, &b, &flags);
            if (b.pEvents)
                b.pEvents->Release();
            if (hr == MF_E_TRANSFORM_NEED_MORE_INPUT)
                return S_OK;
            if (hr == MF_E_TRANSFORM_STREAM_CHANGE) {
                *frame = {};
                CHECK(select_type());
                continue;
            }
            CHECK(hr);
            ComPtr<IMFMediaBuffer> buf;
            CHECK(output->ConvertToContiguousBuffer(&buf));
            BYTE *bytes;
            DWORD used = 0;
            CHECK(buf->Lock(&bytes, nullptr, &used));
            bool valid = used >= stride * rows * 3 / 2;
            if (valid)
                convert(bytes);
            CHECK(buf->Unlock());
            // The inbox MFT requires a fresh sample length and attributes
            // for each output. Reuse its backing allocation across frames.
            CHECK(buf->SetCurrentLength(0));
            CHECK(output->DeleteAllItems());
            if (!valid)
                return MF_E_BUFFERTOOSMALL;
            *frame = Frame{rgb, width, height};
        }
        return E_FAIL;
    }
    HRESULT feed(const BYTE *data, DWORD len, Frame *frame) {
        *frame = {};
        if (!ready)
            return MF_E_INVALIDMEDIATYPE;
        ComPtr<IMFSample> s;
        ComPtr<IMFMediaBuffer> mem;
        CHECK(makeSample(&s));
        CHECK(makeBuffer(len, &mem));
        BYTE *bytes;
        CHECK(mem->Lock(&bytes, nullptr, nullptr));
        memcpy(bytes, data, len);
        CHECK(mem->Unlock());
        CHECK(mem->SetCurrentLength(len));
        CHECK(s->AddBuffer(mem.Get()));
        // Synthetic 100 ns timestamps only order samples. There is no
        // playback clock or timer between input and the returned picture.
        CHECK(s->SetSampleTime(ts));
        CHECK(s->SetSampleDuration(333333));
        ts += 333333;
        HRESULT hr = mft->ProcessInput(0, s.Get(), 0);
        if (hr == MF_E_NOTACCEPTING) {
            CHECK(read(frame));
            hr = mft->ProcessInput(0, s.Get(), 0);
        }
        CHECK(hr);
        return read(frame);
    }
};
extern "C" HRESULT mf_create(Decoder **result) {
    void *mem = HeapAlloc(GetProcessHeap(), 0, sizeof(Decoder));
    if (!mem)
        return E_OUTOFMEMORY;
    Decoder *d = new (mem) Decoder;
    HRESULT hr = d->init();
    if (FAILED(hr)) {
        d->~Decoder();
        HeapFree(GetProcessHeap(), 0, d);
    } else
        *result = d;
    return hr;
}
extern "C" HRESULT mf_decode(Decoder *d, const BYTE *data, DWORD len, Frame *frame) {
    return d->feed(data, len, frame);
}
extern "C" void mf_close(Decoder *d) {
    d->~Decoder();
    HeapFree(GetProcessHeap(), 0, d);
}
