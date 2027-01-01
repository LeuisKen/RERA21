package com.rera21.android;

import android.app.AlertDialog;
import android.app.NativeActivity;
import android.content.ActivityNotFoundException;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Intent;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.CancellationSignal;
import android.os.OperationCanceledException;
import android.system.ErrnoException;
import android.system.Os;
import android.view.DisplayCutout;
import android.view.View;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.widget.Toast;

import java.io.File;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;

/** The native client owns the game, touch gestures and menus. */
public final class MainActivity extends NativeActivity {
    static { System.loadLibrary("rera21_android"); }

    private native boolean nativeAttach();
    private native void nativeDetach();
    private native void nativeResumed(boolean resumed);
    private native void nativeInsets(int left, int top, int right, int bottom);
    private native void nativePicked(String path);

    private static final int TREE = 1, FILE = 2, ZIP = 3;
    private CancellationSignal copy;
    private AlertDialog progress;
    private boolean picking;

    @Override public void onCreate(Bundle state) {
        // NativeActivity starts the Rust event loop in super.onCreate.
        try {
            Path root = getFilesDir().toPath().resolve("RERA21");
            Path saves = Files.createDirectories(root.resolve("saves"));
            String bundle = getIntent().getStringExtra(BundleActivity.EXTRA);
            if (bundle != null && bundle.matches("[0-9a-f]{64}")) {
                Path path = root.resolve("bundled").resolve(bundle);
                if (Files.isDirectory(path)) Os.setenv("RERA21_BUNDLED_ASSETS", path.toString(), true);
            }
            Os.setenv("HOME", getFilesDir().getAbsolutePath(), true);
            Os.setenv("TMPDIR", getCacheDir().getAbsolutePath(), true);
            Os.setenv("RERA21_CONFIG_DIR", root.toString(), true);
            Os.setenv("RERA21_SAVE_DIR", saves.toString(), true);
            for (String font : new String[]{"NotoSansCJK-Regular.ttc", "DroidSansFallback.ttf",
                    "Roboto-Regular.ttf"}) {
                File path = new File("/system/fonts", font);
                if (path.canRead()) {
                    Os.setenv("RERA21_FONT", path.toString(), true);
                    break;
                }
            }
        } catch (IOException | ErrnoException error) {
            throw new IllegalStateException("Cannot prepare the application directory", error);
        }
        Path files = getFilesDir().toPath();
        new Thread(() -> {
            try {
                LocalImport.session(files);
            } catch (IOException ignored) {
                // Retry on the next selection and report any failure to the player.
            }
        }, "picker-cleanup").start();
        if (!nativeAttach()) throw new IllegalStateException("Cannot attach Android host");
        super.onCreate(state);
        WindowManager.LayoutParams params = getWindow().getAttributes();
        params.layoutInDisplayCutoutMode =
                WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES;
        getWindow().setAttributes(params);
        View content = findViewById(android.R.id.content);
        content.setOnApplyWindowInsetsListener((v, insets) -> {
            updateInsets(v, insets);
            return v.onApplyWindowInsets(insets);
        });
        content.addOnLayoutChangeListener((v, l, t, r, b, ol, ot, or, ob) ->
                updateInsets(v, v.getRootWindowInsets()));
        immersive();
        content.requestApplyInsets();
    }

    private static int logical(int px, int height) {
        return (int) Math.ceil(960.0 * px / height);
    }

    @SuppressWarnings("deprecation")
    private void updateInsets(View view, WindowInsets insets) {
        int height = view.getHeight();
        if (insets == null || height <= 0) return;
        int left, top, right, bottom;
        if (Build.VERSION.SDK_INT >= 30) {
            android.graphics.Insets edges = insets.getInsets(WindowInsets.Type.systemBars()
                    | WindowInsets.Type.mandatorySystemGestures() | WindowInsets.Type.displayCutout());
            left = edges.left;
            top = edges.top;
            right = edges.right;
            bottom = edges.bottom;
        } else {
            left = insets.getSystemWindowInsetLeft();
            top = insets.getSystemWindowInsetTop();
            right = insets.getSystemWindowInsetRight();
            bottom = insets.getSystemWindowInsetBottom();
            if (Build.VERSION.SDK_INT >= 29) {
                android.graphics.Insets edges = insets.getMandatorySystemGestureInsets();
                left = Math.max(left, edges.left);
                top = Math.max(top, edges.top);
                right = Math.max(right, edges.right);
                bottom = Math.max(bottom, edges.bottom);
            }
        }
        DisplayCutout cutout = insets.getDisplayCutout();
        if (cutout != null) {
            left = Math.max(left, cutout.getSafeInsetLeft());
            top = Math.max(top, cutout.getSafeInsetTop());
            right = Math.max(right, cutout.getSafeInsetRight());
            bottom = Math.max(bottom, cutout.getSafeInsetBottom());
        }
        nativeInsets(logical(left, height), logical(top, height),
                logical(right, height), logical(bottom, height));
    }

    @SuppressWarnings("deprecation")
    private void immersive() {
        if (Build.VERSION.SDK_INT >= 30) {
            getWindow().setDecorFitsSystemWindows(false);
            WindowInsetsController ctl = getWindow().getInsetsController();
            if (ctl != null) {
                ctl.setSystemBarsBehavior(
                        WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
                ctl.hide(WindowInsets.Type.systemBars());
            }
        } else {
            getWindow().getDecorView().setSystemUiVisibility(View.SYSTEM_UI_FLAG_LAYOUT_STABLE
                    | View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
                    | View.SYSTEM_UI_FLAG_FULLSCREEN | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
                    | View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY);
        }
    }

    // Publish the new state before NativeActivity wakes the native event loop.
    @Override protected void onResume() {
        nativeResumed(true);
        super.onResume();
    }

    @Override protected void onPause() {
        nativeResumed(false);
        super.onPause();
    }

    @Override public void onWindowFocusChanged(boolean focused) {
        super.onWindowFocusChanged(focused);
        if (focused) immersive();
    }

    @Override public void onDestroy() {
        if (copy != null) copy.cancel();
        if (progress != null) progress.dismiss();
        nativeDetach();
        super.onDestroy();
    }

    // Called by JNI only for the user's Paste action. Do not resolve clipboard URIs.
    private String paste() {
        ClipboardManager clipboard = getSystemService(ClipboardManager.class);
        ClipData data = clipboard == null ? null : clipboard.getPrimaryClip();
        if (data == null || data.getItemCount() == 0) return null;
        CharSequence text = data.getItemAt(0).getText();
        return text == null ? null : text.toString();
    }

    private void pick(boolean folder, boolean zipOnly) {
        runOnUiThread(() -> {
            if (isFinishing() || isDestroyed() || picking || copy != null) return;
            Intent intent = new Intent(folder ? Intent.ACTION_OPEN_DOCUMENT_TREE
                    : Intent.ACTION_OPEN_DOCUMENT);
            intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
            intent.putExtra(Intent.EXTRA_LOCAL_ONLY, true);
            if (!folder) {
                intent.addCategory(Intent.CATEGORY_OPENABLE);
                // Some providers label ZIP and MIX files as application/octet-stream.
                intent.setType("*/*");
            }
            picking = true;
            try {
                startActivityForResult(intent, folder ? TREE : zipOnly ? ZIP : FILE);
            } catch (ActivityNotFoundException | SecurityException error) {
                picking = false;
                Toast.makeText(this, R.string.no_picker, Toast.LENGTH_LONG).show();
            }
        });
    }

    @Override protected void onActivityResult(int request, int result, Intent intent) {
        super.onActivityResult(request, result, intent);
        if (request != TREE && request != FILE && request != ZIP) return;
        picking = false;
        Uri uri = intent == null ? null : intent.getData();
        if (result != RESULT_OK || copy != null) return;
        if (uri == null) {
            Toast.makeText(this, R.string.documents_unavailable, Toast.LENGTH_LONG).show();
            return;
        }
        CancellationSignal signal = new CancellationSignal();
        copy = signal;
        progress = new AlertDialog.Builder(this)
                .setMessage(R.string.copying)
                .setNegativeButton(android.R.string.cancel, (d, i) -> signal.cancel())
                .setOnCancelListener(d -> signal.cancel())
                .show();
        new Thread(() -> {
            try {
                Path path = new LocalImport(this, signal).stage(uri, request == TREE, request == ZIP);
                runOnUiThread(() -> finishImport(path, 0));
            } catch (OperationCanceledException cancelled) {
                runOnUiThread(() -> finishImport(null, R.string.documents_unavailable));
            } catch (IOException | RuntimeException error) {
                int message = error instanceof LocalImport.Failure
                        ? ((LocalImport.Failure) error).messageId : R.string.copy_failed;
                runOnUiThread(() -> finishImport(null, message));
            }
        }, "local-import").start();
    }

    private void finishImport(Path path, int error) {
        boolean cancelled = copy.isCanceled();
        copy = null;
        if (!isDestroyed()) progress.dismiss();
        progress = null;
        if (cancelled || isDestroyed() || isFinishing()) return;
        if (path != null) {
            nativePicked(path.toString());
        } else {
            Toast.makeText(this, error, Toast.LENGTH_LONG).show();
        }
    }
}
