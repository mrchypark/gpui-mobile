package dev.gpui.mobile;

import android.app.NativeActivity;
import android.content.Intent;
import android.content.pm.ActivityInfo;
import android.content.pm.PackageManager;
import android.media.AudioManager;
import android.net.Uri;
import android.os.Bundle;
import android.util.Log;
import android.view.KeyEvent;

import androidx.core.splashscreen.SplashScreen;
import dev.gpui.mobile.example.BuildConfig;
import org.gpui.mobile.ble.Ble;

/**
 * Custom Activity extending NativeActivity that integrates with the
 * AndroidX SplashScreen API.
 *
 * On API 31+ the system splash screen is displayed automatically via theme
 * attributes. On API 26-30 the AndroidX compat library emulates the same
 * behavior using the theme's windowBackground drawable.
 *
 * The splash screen is held visible until the Rust native library signals
 * that initialization is complete by setting NATIVE_INITIALIZED to true
 * (see src/android/jni.rs). This prevents the user from seeing an empty
 * or partially-rendered surface during startup.
 *
 * Also handles:
 * - Deep link intents (onNewIntent)
 * - Volume key routing to the MUSIC audio stream
 * - Media button events via MediaSessionCompat
 */
public class GpuiActivity extends GpuiInputActivity {

    /** Whether the native .so has been loaded via System.loadLibrary. */
    private static volatile boolean sNativeLibLoaded = false;
    private volatile boolean gpuiWindowFocused;
    private boolean gpuiResumed;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        invokeOptional("dev.gpui.mobile.GpuiDeepLink", "captureInitialLink",
            new Class<?>[]{ android.app.Activity.class }, this);
        // Install the splash screen BEFORE calling super.onCreate().
        // This is required by the AndroidX SplashScreen API.
        SplashScreen splash = SplashScreen.installSplashScreen(this);

        // NativeActivity loads the .so via dlopen (loadNativeCode), which does
        // NOT register JNI symbols with the classloader. We must call
        // System.loadLibrary() ourselves so that JNI can resolve our native
        // methods. Reading the library name from the manifest meta-data ensures
        // we stay in sync with the nativeLibraryName placeholder.
        if (!sNativeLibLoaded) {
            try {
                ActivityInfo ai = getPackageManager().getActivityInfo(
                        getComponentName(), PackageManager.GET_META_DATA);
                String libName = ai.metaData.getString("android.app.lib_name");
                if (libName != null) {
                    System.loadLibrary(libName);
                    sNativeLibLoaded = true;
                }
            } catch (PackageManager.NameNotFoundException e) {
                // Shouldn't happen — we're querying our own activity.
            } catch (UnsatisfiedLinkError e) {
                // Library may already be loaded by NativeActivity; that's fine.
                sNativeLibLoaded = true;
            }
        }

        // Gradle's BLE mode also builds Rust with --features ble before packaging.
        if (BuildConfig.BLE_ENABLED) {
            Ble.initialize();
        }

        // Keep the splash screen visible until the native side signals readiness.
        splash.setKeepOnScreenCondition(() -> !isNativeReady());

        // Route volume keys to the MUSIC stream so they control media volume
        // rather than the ringer/notification volume.
        setVolumeControlStream(AudioManager.STREAM_MUSIC);

        super.onCreate(savedInstanceState);
    }

    /**
     * Check if the native library is fully initialized.
     * Returns false if the .so hasn't been loaded yet or if
     * NATIVE_INITIALIZED hasn't been set to true.
     */
    private boolean isNativeReady() {
        if (!sNativeLibLoaded) {
            return false;
        }
        try {
            return nativeIsInitialized();
        } catch (UnsatisfiedLinkError e) {
            return false;
        }
    }

    @Override public void onWindowFocusChanged(boolean focused) {
        gpuiWindowFocused = focused;
        super.onWindowFocusChanged(focused);
        if (sNativeLibLoaded) {
            try {
                nativeWindowFocusChanged(focused);
            } catch (UnsatisfiedLinkError ignored) {
                // A host may still load a previously pinned native library.
            }
        }
    }

    public boolean gpuiHasWindowFocus() { return gpuiWindowFocused; }

    private void reconcileWindowFocus(int attempts) {
        if (!gpuiResumed || isFinishing() || isDestroyed()) return;
        if (hasWindowFocus()) {
            gpuiWindowFocused = true;
            if (sNativeLibLoaded) {
                try { nativeWindowFocusChanged(true); } catch (UnsatisfiedLinkError ignored) {}
            }
        } else if (attempts > 0) {
            getWindow().getDecorView().postDelayed(() -> reconcileWindowFocus(attempts - 1), 50);
        }
    }

    private native void nativeWindowFocusChanged(boolean focused);
    private static native boolean nativeHasWindowFocus();

    /**
     * Intercept key events to handle volume and media buttons.
     *
     * NativeActivity normally forwards ALL key events to the native side,
     * which means volume keys would be consumed by the Rust event loop
     * without actually adjusting the system volume. We intercept them here
     * and let the system handle them instead.
     */
    @Override
    public boolean dispatchKeyEvent(KeyEvent event) {
        int keyCode = event.getKeyCode();
        switch (keyCode) {
            case KeyEvent.KEYCODE_VOLUME_UP:
            case KeyEvent.KEYCODE_VOLUME_DOWN:
            case KeyEvent.KEYCODE_VOLUME_MUTE:
                // Let the system handle volume keys (adjusts STREAM_MUSIC).
                // Don't pass to NativeActivity's native input handler.
                return super.dispatchKeyEvent(event);

            case KeyEvent.KEYCODE_MEDIA_PLAY:
            case KeyEvent.KEYCODE_MEDIA_PAUSE:
            case KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE:
            case KeyEvent.KEYCODE_MEDIA_NEXT:
            case KeyEvent.KEYCODE_MEDIA_PREVIOUS:
            case KeyEvent.KEYCODE_MEDIA_STOP:
            case KeyEvent.KEYCODE_HEADSETHOOK:
                // Route media buttons through the MediaSession.
                // MediaButtonReceiver will dispatch to our session callback.
                return super.dispatchKeyEvent(event);

            default:
                return super.dispatchKeyEvent(event);
        }
    }

    @Override
    protected void onDestroy() {
        invokeOptional("dev.gpui.mobile.GpuiLocation", "setHostResumed",
            new Class<?>[]{ android.app.Activity.class, boolean.class }, this, false);
        GpuiThermal.unregister(this);
        invokeOptional("dev.gpui.mobile.GpuiSensors", "setHostResumed",
            new Class<?>[]{ android.app.Activity.class, boolean.class }, this, false);
        // Release media session when activity is destroyed.
        invokeOptional("dev.gpui.mobile.GpuiMediaSession", "release", new Class<?>[0]);
        super.onDestroy();
    }

    @Override
    protected void onResume() {
        super.onResume();
        gpuiResumed = true;
        getWindow().getDecorView().post(() -> reconcileWindowFocus(100));
        invokeOptional("dev.gpui.mobile.GpuiLocation", "setHostResumed",
            new Class<?>[]{ android.app.Activity.class, boolean.class }, this, true);
        invokeOptional("dev.gpui.mobile.GpuiSensors", "setHostResumed",
            new Class<?>[]{ android.app.Activity.class, boolean.class }, this, true);
        GpuiServiceProbe.resumed(this);
    }

    @Override
    protected void onPause() {
        gpuiResumed = false;
        gpuiWindowFocused = false;
        if (sNativeLibLoaded) {
            try { nativeWindowFocusChanged(false); } catch (UnsatisfiedLinkError ignored) {}
        }
        GpuiServiceProbe.paused();
        invokeOptional("dev.gpui.mobile.GpuiLocation", "setHostResumed",
            new Class<?>[]{ android.app.Activity.class, boolean.class }, this, false);
        invokeOptional("dev.gpui.mobile.GpuiSensors", "setHostResumed",
            new Class<?>[]{ android.app.Activity.class, boolean.class }, this, false);
        super.onPause();
    }

    /** Calls a static helper in a package java folder when it is on the classpath. */
    private static void invokeOptional(
        String className,
        String methodName,
        Class<?>[] paramTypes,
        Object... args
    ) {
        try {
            Class.forName(className).getMethod(methodName, paramTypes).invoke(null, args);
        } catch (ClassNotFoundException ignored) {
            // Optional package java source directory not included in this build.
        } catch (ReflectiveOperationException e) {
            Log.w("GpuiActivity", className + "." + methodName + " failed", e);
        }
    }

    /**
     * Handle new intents delivered to this singleTask activity.
     *
     * When the app is already running and a deeplink is opened
     * (e.g. `adb shell am start -d gpui://video_player`), this method
     * receives the new intent. We update the activity's intent and
     * notify the Rust side via JNI.
     */
    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);

        Uri data = intent.getData();
        if (data != null) {
            String url = data.toString();
            Log.i("GpuiActivity", "onNewIntent deeplink: " + url);
            try {
                nativeOnDeepLink(url);
            } catch (UnsatisfiedLinkError e) {
                Log.w("GpuiActivity", "nativeOnDeepLink not available yet");
            }
        }
    }

    /**
     * JNI bridge to check if the Rust NATIVE_INITIALIZED flag is set.
     */
    private static native boolean nativeIsInitialized();

    /**
     * JNI bridge to notify Rust of an incoming deeplink URL.
     */
    private static native void nativeOnDeepLink(String url);
}
