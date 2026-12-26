package dev.gpui.mobile;

import android.app.Activity;
import android.content.Context;
import android.util.Log;
import android.util.SparseArray;

import java.lang.reflect.Constructor;
import java.lang.reflect.Method;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.UUID;
import java.util.concurrent.atomic.AtomicInteger;

/**
 * Reflective ARCore 6DoF session bridge for `gpui-mobile`'s optional `ar` feature.
 *
 * <p>Uses reflection against `com.google.ar.core.*` so projects that do not bundle
 * `com.google.ar:core` still compile cleanly and see {@link #isSupported(Activity)} == false.</p>
 */
public final class GpuiAr {
    private static final String TAG = "GpuiAr";
    private static final AtomicInteger sNextId = new AtomicInteger(1);
    private static final SparseArray<ArHolder> sSessions = new SparseArray<>();

    private static final class ArHolder {
        final Object session;
        volatile Object lastFrame;
        final Map<String, Object> anchors = new HashMap<>();

        ArHolder(Object session) {
            this.session = session;
        }
    }

    public static boolean isSupported(Activity activity) {
        if (activity == null) return false;
        try {
            Class<?> apkClass = Class.forName("com.google.ar.core.ArCoreApk");
            Object apk = apkClass.getMethod("getInstance").invoke(null);
            Object availability = apkClass.getMethod("checkAvailability", Context.class)
                .invoke(apk, activity.getApplicationContext());
            if (availability == null) return false;
            Object supported = availability.getClass().getMethod("isSupported").invoke(availability);
            return Boolean.TRUE.equals(supported);
        } catch (Throwable t) {
            return false;
        }
    }

    public static int startSession(Activity activity, int alignment, int planeDetection) {
        if (activity == null) return 0;
        try {
            Class<?> sessionClass = Class.forName("com.google.ar.core.Session");
            Constructor<?> ctor = sessionClass.getConstructor(Context.class);
            Object session = ctor.newInstance(activity);

            Class<?> configClass = Class.forName("com.google.ar.core.Config");
            Object config = configClass.getConstructor(sessionClass).newInstance(session);

            try {
                Class<?> planeModeClass = Class.forName("com.google.ar.core.Config$PlaneFindingMode");
                String modeName;
                switch (planeDetection) {
                    case 0: modeName = "DISABLED"; break;
                    case 1: modeName = "HORIZONTAL"; break;
                    case 2: modeName = "VERTICAL"; break;
                    default: modeName = "HORIZONTAL_AND_VERTICAL"; break;
                }
                Object mode = Enum.valueOf((Class<Enum>) planeModeClass, modeName);
                configClass.getMethod("setPlaneFindingMode", planeModeClass).invoke(config, mode);
            } catch (Throwable ignored) {}

            sessionClass.getMethod("configure", configClass).invoke(session, config);
            sessionClass.getMethod("resume").invoke(session);

            int id = sNextId.getAndIncrement();
            synchronized (sSessions) {
                sSessions.put(id, new ArHolder(session));
            }
            return id;
        } catch (Throwable t) {
            Log.w(TAG, "startSession failed (is com.google.ar:core on classpath?)", t);
            return 0;
        }
    }

    public static void pauseSession(int id) {
        ArHolder holder = getHolder(id);
        if (holder == null) return;
        try {
            holder.session.getClass().getMethod("pause").invoke(holder.session);
        } catch (Throwable t) {
            Log.w(TAG, "pauseSession failed", t);
        }
    }

    public static boolean resumeSession(int id) {
        ArHolder holder = getHolder(id);
        if (holder == null) return false;
        try {
            holder.session.getClass().getMethod("resume").invoke(holder.session);
            return true;
        } catch (Throwable t) {
            Log.w(TAG, "resumeSession failed", t);
            return false;
        }
    }

    /**
     * Returns float[35]: [camTransform(16), projMatrix(16), trackingState(0..2), limitedReason(0..4), tsMs].
     */
    public static float[] latestPose(int id, float viewportW, float viewportH) {
        ArHolder holder = getHolder(id);
        if (holder == null) return null;
        try {
            if (viewportW > 0f && viewportH > 0f) {
                try {
                    holder.session.getClass()
                        .getMethod("setDisplayGeometry", int.class, int.class, int.class)
                        .invoke(holder.session, 0, (int) viewportW, (int) viewportH);
                } catch (Throwable ignored) {}
            }
            Object frame = holder.session.getClass().getMethod("update").invoke(holder.session);
            if (frame == null) return null;
            holder.lastFrame = frame;

            Object camera = frame.getClass().getMethod("getCamera").invoke(frame);
            Object pose = camera.getClass().getMethod("getDisplayOrientedPose").invoke(camera);
            float[] cam = new float[16];
            pose.getClass().getMethod("toMatrix", float[].class, int.class).invoke(pose, cam, 0);

            float[] proj = new float[16];
            camera.getClass()
                .getMethod("getProjectionMatrix", float[].class, int.class, float.class, float.class)
                .invoke(camera, proj, 0, 0.05f, 1000.0f);

            Object tsObj = camera.getClass().getMethod("getTrackingState").invoke(camera);
            String tsName = tsObj != null ? tsObj.toString() : "STOPPED";
            int stateCode = "TRACKING".equals(tsName) ? 2 : ("PAUSED".equals(tsName) ? 1 : 0);

            int reasonCode = 4;
            if (stateCode == 1) {
                Object reasonObj = camera.getClass().getMethod("getTrackingFailureReason").invoke(camera);
                String rName = reasonObj != null ? reasonObj.toString() : "";
                if ("NONE".equals(rName)) reasonCode = 0;
                else if ("EXCESSIVE_MOTION".equals(rName)) reasonCode = 1;
                else if ("INSUFFICIENT_FEATURES".equals(rName) || "INSUFFICIENT_LIGHT".equals(rName)) reasonCode = 2;
            }

            long tsNs = ((Long) frame.getClass().getMethod("getTimestamp").invoke(frame)).longValue();
            float[] out = new float[35];
            System.arraycopy(cam, 0, out, 0, 16);
            System.arraycopy(proj, 0, out, 16, 16);
            out[32] = stateCode;
            out[33] = reasonCode;
            out[34] = (float) (tsNs / 1_000_000.0);
            return out;
        } catch (Throwable t) {
            Log.w(TAG, "latestPose failed", t);
            return null;
        }
    }

    /**
     * Returns float[17]: [hitTransform(16), distanceMeters], or null if no plane hit.
     */
    public static float[] raycastPlane(int id, float normX, float normY) {
        ArHolder holder = getHolder(id);
        if (holder == null || holder.lastFrame == null) return null;
        try {
            Object frame = holder.lastFrame;
            Method hitTest = frame.getClass().getMethod("hitTest", float.class, float.class);
            @SuppressWarnings("unchecked")
            List<Object> hits = (List<Object>) hitTest.invoke(frame, normX, normY);
            if (hits == null || hits.isEmpty()) return null;
            Object first = hits.get(0);
            Object pose = first.getClass().getMethod("getHitPose").invoke(first);
            float dist = ((Float) first.getClass().getMethod("getDistance").invoke(first)).floatValue();
            float[] out = new float[17];
            pose.getClass().getMethod("toMatrix", float[].class, int.class).invoke(pose, out, 0);
            out[16] = dist;
            return out;
        } catch (Throwable t) {
            Log.w(TAG, "raycastPlane failed", t);
            return null;
        }
    }

    public static String createAnchor(int id, float[] transform16) {
        ArHolder holder = getHolder(id);
        if (holder == null || transform16 == null || transform16.length < 16) return null;
        try {
            Class<?> poseClass = Class.forName("com.google.ar.core.Pose");
            float[] translation = new float[] { transform16[12], transform16[13], transform16[14] };
            float[] quat = new float[] { 0f, 0f, 0f, 1f };
            Object pose = poseClass.getMethod("makeTranslation", float[].class).invoke(null, (Object) translation);
            if (pose == null) {
                pose = poseClass.getConstructor(float[].class, float[].class).newInstance(translation, quat);
            }
            Object anchor = holder.session.getClass().getMethod("createAnchor", poseClass).invoke(holder.session, pose);
            String anchorId = UUID.randomUUID().toString();
            synchronized (holder.anchors) {
                holder.anchors.put(anchorId, anchor);
            }
            return anchorId;
        } catch (Throwable t) {
            Log.w(TAG, "createAnchor failed", t);
            return null;
        }
    }

    public static void removeAnchor(int id, String anchorId) {
        ArHolder holder = getHolder(id);
        if (holder == null || anchorId == null) return;
        Object anchor;
        synchronized (holder.anchors) {
            anchor = holder.anchors.remove(anchorId);
        }
        if (anchor == null) return;
        try {
            anchor.getClass().getMethod("detach").invoke(anchor);
        } catch (Throwable t) {
            Log.w(TAG, "removeAnchor failed", t);
        }
    }

    public static void disposeSession(int id) {
        ArHolder holder;
        synchronized (sSessions) {
            holder = sSessions.get(id);
            sSessions.remove(id);
        }
        if (holder == null) return;
        try {
            holder.session.getClass().getMethod("close").invoke(holder.session);
        } catch (Throwable t) {
            Log.w(TAG, "disposeSession failed", t);
        }
    }

    private static ArHolder getHolder(int id) {
        synchronized (sSessions) {
            return sSessions.get(id);
        }
    }

    private GpuiAr() {}
}
