#pragma once
#include <stdint.h>
#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

#define SMP_CODEC_MAGIC 0x534D5001
#define SMP_TILE_FLAG   (1 << 4)
#define SMP_MAX_PLANES  4

typedef uint32_t FrameId;
typedef struct CodecCtx CodecCtx;

typedef enum {
    PIXEL_NV12 = 0,
    PIXEL_RGBA8 = 1,
    PIXEL_FP16 = 2
} PixelFormat;

typedef struct FrameHeader {
    FrameId id;
    uint32_t width;
    uint32_t height;
    PixelFormat format;
} FrameHeader;

extern CodecCtx* codec_open(uint32_t width, uint32_t height);
extern int32_t codec_decode_frame(CodecCtx* ctx, const uint8_t* src, size_t len, uint8_t* dst);
extern void codec_close(CodecCtx* ctx);

#ifdef __cplusplus
}
#endif
