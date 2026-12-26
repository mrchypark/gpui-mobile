#import <Foundation/Foundation.h>
#import <UIKit/UIKit.h>
#include <stdbool.h>
#include <stdint.h>
#include <string.h>
#include <math.h>

#if !TARGET_OS_SIMULATOR && __has_include(<ARKit/ARKit.h>)
#import <ARKit/ARKit.h>
#define GPUI_HAS_ARKIT 1
#else
#define GPUI_HAS_ARKIT 0
#endif

#if GPUI_HAS_ARKIT

@interface GpuiArSessionHolder : NSObject
@property(nonatomic, strong) ARSession *session;
@property(nonatomic, strong) ARWorldTrackingConfiguration *config;
@property(nonatomic, strong) NSMutableDictionary<NSString *, ARAnchor *> *anchors;
@end

@implementation GpuiArSessionHolder
@end

static NSMutableDictionary<NSNumber *, GpuiArSessionHolder *> *ar_sessions(void) {
    static NSMutableDictionary *map;
    static dispatch_once_t once;
    dispatch_once(&once, ^{ map = [NSMutableDictionary new]; });
    return map;
}

static uintptr_t next_ar_id(void) {
    static uintptr_t counter = 0;
    return ++counter;
}

static void write_simd4x4(simd_float4x4 m, float *out16) {
    for (int c = 0; c < 4; c++) {
        out16[c * 4 + 0] = m.columns[c].x;
        out16[c * 4 + 1] = m.columns[c].y;
        out16[c * 4 + 2] = m.columns[c].z;
        out16[c * 4 + 3] = m.columns[c].w;
    }
}

static simd_float4x4 read_simd4x4(const float *in16) {
    simd_float4x4 m;
    for (int c = 0; c < 4; c++) {
        m.columns[c] = simd_make_float4(
            in16[c * 4 + 0], in16[c * 4 + 1], in16[c * 4 + 2], in16[c * 4 + 3]
        );
    }
    return m;
}

bool gpui_ar_is_supported(void) {
    return [ARWorldTrackingConfiguration isSupported];
}

uintptr_t gpui_ar_start_session(int32_t alignment, int32_t plane_detection) {
    if (![ARWorldTrackingConfiguration isSupported]) return 0;
    ARWorldTrackingConfiguration *cfg = [ARWorldTrackingConfiguration new];
    cfg.worldAlignment = (alignment == 1)
        ? ARWorldAlignmentGravityAndHeading
        : ARWorldAlignmentGravity;
    ARPlaneDetection planes = ARPlaneDetectionNone;
    if (plane_detection == 1) planes = ARPlaneDetectionHorizontal;
    else if (plane_detection == 2) planes = ARPlaneDetectionVertical;
    else if (plane_detection == 3) planes = ARPlaneDetectionHorizontal | ARPlaneDetectionVertical;
    cfg.planeDetection = planes;

    ARSession *session = [ARSession new];
    [session runWithConfiguration:cfg];

    GpuiArSessionHolder *holder = [GpuiArSessionHolder new];
    holder.session = session;
    holder.config = cfg;
    holder.anchors = [NSMutableDictionary new];

    uintptr_t sid = next_ar_id();
    @synchronized(ar_sessions()) {
        ar_sessions()[@(sid)] = holder;
    }
    return sid;
}

bool gpui_ar_pause_session(uintptr_t sid) {
    @synchronized(ar_sessions()) {
        GpuiArSessionHolder *holder = ar_sessions()[@(sid)];
        if (!holder) return false;
        [holder.session pause];
        return true;
    }
}

bool gpui_ar_resume_session(uintptr_t sid) {
    @synchronized(ar_sessions()) {
        GpuiArSessionHolder *holder = ar_sessions()[@(sid)];
        if (!holder) return false;
        [holder.session runWithConfiguration:holder.config];
        return true;
    }
}

bool gpui_ar_latest_pose(
    uintptr_t sid,
    float viewport_w,
    float viewport_h,
    float *out_cam16,
    float *out_proj16,
    int32_t *out_state,
    int32_t *out_reason,
    uint64_t *out_ts_ns
) {
    GpuiArSessionHolder *holder = nil;
    @synchronized(ar_sessions()) {
        holder = ar_sessions()[@(sid)];
    }
    if (!holder) return false;
    ARFrame *frame = holder.session.currentFrame;
    if (!frame) return false;

    ARCamera *cam = frame.camera;
    write_simd4x4(cam.transform, out_cam16);
    CGSize vp = CGSizeMake(viewport_w > 1.0f ? viewport_w : 1.0f, viewport_h > 1.0f ? viewport_h : 1.0f);
    simd_float4x4 proj = [cam projectionMatrixForViewportSize:vp
                                                  orientation:UIInterfaceOrientationPortrait
                                                        zNear:0.05f
                                                         zFar:1000.0f];
    write_simd4x4(proj, out_proj16);

    int32_t st = 0;
    int32_t reason = 4;
    switch (cam.trackingState) {
        case ARTrackingStateNormal: st = 2; break;
        case ARTrackingStateLimited:
            st = 1;
            switch (cam.trackingStateReason) {
                case ARTrackingStateReasonInitializing: reason = 0; break;
                case ARTrackingStateReasonExcessiveMotion: reason = 1; break;
                case ARTrackingStateReasonInsufficientFeatures: reason = 2; break;
                case ARTrackingStateReasonRelocalizing: reason = 3; break;
                default: reason = 4; break;
            }
            break;
        default: st = 0; break;
    }
    *out_state = st;
    *out_reason = reason;
    *out_ts_ns = (uint64_t)(frame.timestamp * 1000000000.0);
    return true;
}

bool gpui_ar_raycast_plane(
    uintptr_t sid,
    float norm_x,
    float norm_y,
    float *out_transform16,
    float *out_distance
) {
    GpuiArSessionHolder *holder = nil;
    @synchronized(ar_sessions()) {
        holder = ar_sessions()[@(sid)];
    }
    if (!holder) return false;
    ARFrame *frame = holder.session.currentFrame;
    if (!frame) return false;

    ARRaycastQuery *query = [frame raycastQueryFromPoint:CGPointMake(norm_x, norm_y)
                                          allowingTarget:ARRaycastTargetEstimatedPlane
                                               alignment:ARRaycastTargetAlignmentHorizontal];
    NSArray<ARRaycastResult *> *results = [holder.session raycast:query];
    if (results.count == 0) return false;

    ARRaycastResult *hit = results.firstObject;
    write_simd4x4(hit.worldTransform, out_transform16);
    simd_float3 camPos = frame.camera.transform.columns[3].xyz;
    simd_float3 hitPos = hit.worldTransform.columns[3].xyz;
    *out_distance = simd_distance(camPos, hitPos);
    return true;
}

bool gpui_ar_create_anchor(uintptr_t sid, const float *transform16, char *out_id, size_t out_id_cap) {
    GpuiArSessionHolder *holder = nil;
    @synchronized(ar_sessions()) {
        holder = ar_sessions()[@(sid)];
    }
    if (!holder || !transform16 || !out_id || out_id_cap == 0) return false;
    ARAnchor *anchor = [[ARAnchor alloc] initWithTransform:read_simd4x4(transform16)];
    [holder.session addAnchor:anchor];
    NSString *uuid = anchor.identifier.UUIDString;
    @synchronized(holder.anchors) {
        holder.anchors[uuid] = anchor;
    }
    strlcpy(out_id, uuid.UTF8String, out_id_cap);
    return true;
}

bool gpui_ar_remove_anchor(uintptr_t sid, const char *anchor_id) {
    if (!anchor_id) return false;
    GpuiArSessionHolder *holder = nil;
    @synchronized(ar_sessions()) {
        holder = ar_sessions()[@(sid)];
    }
    if (!holder) return false;
    NSString *key = [NSString stringWithUTF8String:anchor_id];
    ARAnchor *anchor = nil;
    @synchronized(holder.anchors) {
        anchor = holder.anchors[key];
        if (anchor) [holder.anchors removeObjectForKey:key];
    }
    if (!anchor) return false;
    [holder.session removeAnchor:anchor];
    return true;
}

void gpui_ar_dispose_session(uintptr_t sid) {
    GpuiArSessionHolder *holder = nil;
    @synchronized(ar_sessions()) {
        holder = ar_sessions()[@(sid)];
        if (holder) [ar_sessions() removeObjectForKey:@(sid)];
    }
    if (holder) {
        [holder.session pause];
    }
}

#else

bool gpui_ar_is_supported(void) { return false; }
uintptr_t gpui_ar_start_session(int32_t alignment, int32_t plane_detection) {
    (void)alignment; (void)plane_detection; return 0;
}
bool gpui_ar_pause_session(uintptr_t sid) { (void)sid; return false; }
bool gpui_ar_resume_session(uintptr_t sid) { (void)sid; return false; }
bool gpui_ar_latest_pose(
    uintptr_t sid, float vw, float vh, float *c, float *p, int32_t *s, int32_t *r, uint64_t *t
) {
    (void)sid; (void)vw; (void)vh; (void)c; (void)p; (void)s; (void)r; (void)t;
    return false;
}
bool gpui_ar_raycast_plane(uintptr_t sid, float nx, float ny, float *tr, float *d) {
    (void)sid; (void)nx; (void)ny; (void)tr; (void)d;
    return false;
}
bool gpui_ar_create_anchor(uintptr_t sid, const float *tr, char *out_id, size_t cap) {
    (void)sid; (void)tr; (void)out_id; (void)cap;
    return false;
}
bool gpui_ar_remove_anchor(uintptr_t sid, const char *id) {
    (void)sid; (void)id; return false;
}
void gpui_ar_dispose_session(uintptr_t sid) { (void)sid; }

#endif
