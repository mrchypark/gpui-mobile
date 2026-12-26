#import <AVFoundation/AVFoundation.h>
#import <CoreMedia/CoreMedia.h>
#import <CoreVideo/CoreVideo.h>
#import <Foundation/Foundation.h>
#include <stdint.h>
#include <stddef.h>

extern void gpui_camera_on_frame(
    uintptr_t handle_id,
    uint32_t width,
    uint32_t height,
    uint32_t bytes_per_row,
    uint32_t format,
    uint64_t timestamp_ns,
    const uint8_t *data,
    size_t len
);

@interface GpuiCameraFrameDelegate : NSObject <AVCaptureVideoDataOutputSampleBufferDelegate>
@property(nonatomic) uintptr_t handleId;
@property(nonatomic) uint32_t format;
@property(nonatomic) uint64_t minIntervalNs;
@property(nonatomic) uint64_t lastDeliveredNs;
@property(nonatomic, strong) AVCaptureVideoDataOutput *output;
@property(nonatomic, strong) dispatch_queue_t queue;
@end

@implementation GpuiCameraFrameDelegate

- (void)captureOutput:(AVCaptureOutput *)output
didOutputSampleBuffer:(CMSampleBufferRef)sampleBuffer
       fromConnection:(AVCaptureConnection *)connection {
    (void)output;
    (void)connection;
    CMTime pts = CMSampleBufferGetPresentationTimeStamp(sampleBuffer);
    uint64_t tsNs = 0;
    if (CMTIME_IS_VALID(pts) && pts.timescale > 0 && pts.value >= 0) {
        tsNs = (uint64_t)(((__int128)pts.value * 1000000000) / pts.timescale);
    }
    if (self.minIntervalNs > 0 && self.lastDeliveredNs > 0 && tsNs > self.lastDeliveredNs
        && (tsNs - self.lastDeliveredNs) < self.minIntervalNs) {
        return;
    }
    CVImageBufferRef imageBuffer = CMSampleBufferGetImageBuffer(sampleBuffer);
    if (!imageBuffer) return;

    if (CVPixelBufferLockBaseAddress(imageBuffer, kCVPixelBufferLock_ReadOnly) != kCVReturnSuccess) {
        return;
    }
    self.lastDeliveredNs = tsNs;

    if (self.format == 1) {
        // BGRA8888
        uint32_t width = (uint32_t)CVPixelBufferGetWidth(imageBuffer);
        uint32_t height = (uint32_t)CVPixelBufferGetHeight(imageBuffer);
        uint32_t stride = (uint32_t)CVPixelBufferGetBytesPerRow(imageBuffer);
        const uint8_t *base = (const uint8_t *)CVPixelBufferGetBaseAddress(imageBuffer);
        if (base && width > 0 && height > 0 && stride > 0) {
            gpui_camera_on_frame(self.handleId, width, height, stride, 1, tsNs, base, (size_t)stride * height);
        }
    } else {
        // Grayscale8 from bi-planar YUV Y-plane
        uint32_t width = (uint32_t)CVPixelBufferGetWidthOfPlane(imageBuffer, 0);
        uint32_t height = (uint32_t)CVPixelBufferGetHeightOfPlane(imageBuffer, 0);
        uint32_t stride = (uint32_t)CVPixelBufferGetBytesPerRowOfPlane(imageBuffer, 0);
        const uint8_t *base = (const uint8_t *)CVPixelBufferGetBaseAddressOfPlane(imageBuffer, 0);
        if (base && width > 0 && height > 0 && stride > 0) {
            gpui_camera_on_frame(self.handleId, width, height, stride, 0, tsNs, base, (size_t)stride * height);
        }
    }
    CVPixelBufferUnlockBaseAddress(imageBuffer, kCVPixelBufferLock_ReadOnly);
}

@end

static NSMutableDictionary<NSNumber *, GpuiCameraFrameDelegate *> *delegates(void) {
    static NSMutableDictionary *map;
    static dispatch_once_t once;
    dispatch_once(&once, ^{ map = [NSMutableDictionary new]; });
    return map;
}

bool gpui_camera_start_frame_stream(void *session_ptr, uintptr_t handle_id, float max_fps, uint32_t format) {
    if (!session_ptr) return false;
    AVCaptureSession *session = (__bridge AVCaptureSession *)session_ptr;
    @synchronized(delegates()) {
        GpuiCameraFrameDelegate *existing = delegates()[@(handle_id)];
        if (existing) {
            [session beginConfiguration];
            [session removeOutput:existing.output];
            [session commitConfiguration];
            [delegates() removeObjectForKey:@(handle_id)];
        }

        AVCaptureVideoDataOutput *output = [AVCaptureVideoDataOutput new];
        output.alwaysDiscardsLateVideoFrames = YES;
        OSType pixelFormat = (format == 1)
            ? kCVPixelFormatType_32BGRA
            : kCVPixelFormatType_420YpCbCr8BiPlanarFullRange;
        output.videoSettings = @{
            (NSString *)kCVPixelBufferPixelFormatTypeKey: @(pixelFormat)
        };

        GpuiCameraFrameDelegate *delegate = [GpuiCameraFrameDelegate new];
        delegate.handleId = handle_id;
        delegate.format = (format == 1) ? 1 : 0;
        delegate.minIntervalNs = (max_fps > 0.0f) ? (uint64_t)(1000000000.0 / (double)max_fps) : 0;
        delegate.output = output;
        delegate.queue = dispatch_queue_create("dev.gpui.mobile.camera.frames", DISPATCH_QUEUE_SERIAL);
        [output setSampleBufferDelegate:delegate queue:delegate.queue];

        [session beginConfiguration];
        BOOL added = [session canAddOutput:output];
        if (added) {
            [session addOutput:output];
        }
        [session commitConfiguration];

        if (!added) return false;
        delegates()[@(handle_id)] = delegate;
        return true;
    }
}

void gpui_camera_stop_frame_stream(void *session_ptr, uintptr_t handle_id) {
    AVCaptureSession *session = (__bridge AVCaptureSession *)session_ptr;
    @synchronized(delegates()) {
        GpuiCameraFrameDelegate *existing = delegates()[@(handle_id)];
        if (!existing) return;
        [existing.output setSampleBufferDelegate:nil queue:NULL];
        if (session) {
            [session beginConfiguration];
            [session removeOutput:existing.output];
            [session commitConfiguration];
        }
        [delegates() removeObjectForKey:@(handle_id)];
    }
}
