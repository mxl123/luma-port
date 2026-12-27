#pragma once
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif
// 'out' is a Rust-owned output slot valid for this synchronous decode only.
// Both NV12 planes must remain locked until this call returns.
int32_t luma_store_nv12(void *out, const uint8_t *y, size_t y_stride,
                        const uint8_t *uv, size_t uv_stride, size_t width, size_t height);
void luma_clear_picture(void *out);
#ifdef __cplusplus
}
#endif
