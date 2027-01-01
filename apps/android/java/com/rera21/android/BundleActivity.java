package com.rera21.android;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Intent;
import android.content.res.AssetManager;
import android.os.Bundle;
import android.util.Log;
import android.view.Gravity;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.TextView;

import java.io.BufferedReader;
import java.io.IOException;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.DirectoryStream;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.nio.file.StandardOpenOption;
import java.security.MessageDigest;
import java.util.ArrayList;
import java.util.List;

/** Launcher enabled only in private builds containing an explicit game selection. */
public final class BundleActivity extends Activity {
    static final String EXTRA = "com.rera21.android.INSTALLED_BUNDLE";
    private static final Object LOCK = new Object();
    private ProgressBar progress;
    private boolean resumed;
    private String ready;
    private volatile boolean stopped;

    @Override public void onCreate(Bundle state) {
        super.onCreate(state);
        if (!isTaskRoot() && Intent.ACTION_MAIN.equals(getIntent().getAction())) {
            finish();
            return;
        }
        LinearLayout layout = new LinearLayout(this);
        layout.setOrientation(LinearLayout.VERTICAL);
        layout.setGravity(Gravity.CENTER);
        TextView title = new TextView(this);
        title.setText(R.string.preparing);
        title.setGravity(Gravity.CENTER);
        layout.addView(title);
        progress = new ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal);
        progress.setMax(100);
        layout.addView(progress, getResources().getDisplayMetrics().widthPixels / 2,
                LinearLayout.LayoutParams.WRAP_CONTENT);
        setContentView(layout);
        new Thread(() -> {
            try {
                String key;
                synchronized (LOCK) {
                    if (stopped) return;
                    key = install();
                }
                runOnUiThread(() -> {
                    ready = key;
                    launchIfReady();
                });
            } catch (IOException | RuntimeException error) {
                if (stopped) return;
                Log.e("RERA21", "Game data installation failed", error);
                runOnUiThread(() -> {
                    if (!isFinishing() && !isDestroyed()) {
                        new AlertDialog.Builder(this)
                                .setMessage(R.string.copy_failed)
                                .setPositiveButton(android.R.string.ok, (d, w) -> finish())
                                .setOnCancelListener(d -> finish()).show();
                    }
                });
            }
        }, "prepare-game").start();
    }

    @Override protected void onResume() {
        super.onResume();
        resumed = true;
        launchIfReady();
    }

    @Override protected void onPause() {
        resumed = false;
        super.onPause();
    }

    @Override protected void onDestroy() {
        stopped = true;
        super.onDestroy();
    }

    private void launchIfReady() {
        if (resumed && ready != null && !isFinishing() && !stopped) {
            startActivity(new Intent(this, MainActivity.class).putExtra(EXTRA, ready));
            finish();
        }
    }

    private static String hex(byte[] digest) {
        StringBuilder out = new StringBuilder(digest.length * 2);
        for (byte b : digest) {
            out.append(Character.forDigit((b & 255) >> 4, 16));
            out.append(Character.forDigit(b & 15, 16));
        }
        return out.toString();
    }

    private static final class Entry {
        final String name;
        final long size;
        final String hash;

        Entry(String line) throws IOException {
            String[] parts = line.split(" ");
            if (parts.length != 3 || !parts[0].matches("[a-z0-9_-]{1,100}\\.mix")
                    || !parts[2].matches("[0-9a-f]{64}")) throw new IOException("Invalid index");
            name = parts[0];
            size = Long.parseLong(parts[1]);
            hash = parts[2];
            if (size < 1 || size > (1L << 30)) throw new IOException("Invalid resource size");
        }
    }

    private static boolean complete(Path slot, List<Entry> entries) throws IOException {
        if (!Files.isDirectory(slot, LinkOption.NOFOLLOW_LINKS)) return false;
        for (Entry entry : entries) {
            Path file = slot.resolve(entry.name);
            if (!Files.isRegularFile(file, LinkOption.NOFOLLOW_LINKS)
                    || Files.size(file) != entry.size) return false;
        }
        return true;
    }

    private String install() throws IOException {
        AssetManager assets = getAssets();
        MessageDigest digest = LocalImport.sha256();
        List<Entry> entries = new ArrayList<>();
        long total = 0;
        try (BufferedReader reader = new BufferedReader(new InputStreamReader(
                assets.open("bundle/index"), StandardCharsets.US_ASCII))) {
            String line;
            while ((line = reader.readLine()) != null) {
                Entry entry = new Entry(line);
                total += entry.size;
                entries.add(entry);
                digest.update((line + "\n").getBytes(StandardCharsets.US_ASCII));
            }
        }
        if (entries.isEmpty()) throw new IOException("Empty resource selection");
        String key = hex(digest.digest());
        Path root = LocalImport.privateFolder(getFilesDir().toPath(), "RERA21");
        Path bundles = LocalImport.privateFolder(root, "bundled");
        Path slot = bundles.resolve(key);
        Path staging = bundles.resolve(".pending");
        LocalImport.discard(staging);
        if (!complete(slot, entries)) {
            LocalImport.discard(slot);
            Files.createDirectory(staging);
            try {
                byte[] bytes = new byte[256 * 1024];
                int last = 0;
                long written = 0;
                for (Entry entry : entries) {
                    long count = 0;
                    try (InputStream in = assets.open("bundle/" + entry.name, AssetManager.ACCESS_STREAMING);
                         OutputStream out = Files.newOutputStream(staging.resolve(entry.name),
                                 StandardOpenOption.CREATE_NEW, StandardOpenOption.WRITE)) {
                        int n;
                        while ((n = in.read(bytes)) != -1) {
                            if (stopped) throw new IOException("Preparation cancelled");
                            count += n;
                            if (count > entry.size) throw new IOException("Oversize resource");
                            digest.update(bytes, 0, n);
                            out.write(bytes, 0, n);
                            written += n;
                            int percent = (int) (written * 100 / total);
                            if (percent != last) {
                                last = percent;
                                runOnUiThread(() -> progress.setProgress(percent));
                            }
                        }
                    }
                    if (count != entry.size || !hex(digest.digest()).equals(entry.hash)) {
                        throw new IOException("Incomplete resource");
                    }
                }
                Files.move(staging, slot, StandardCopyOption.ATOMIC_MOVE);
            } finally {
                LocalImport.discard(staging);
            }
        }
        // Only retire a previous packaged slot after the replacement is ready.
        try (DirectoryStream<Path> slots = Files.newDirectoryStream(bundles)) {
            for (Path old : slots) {
                if (!old.equals(slot) && old.getFileName().toString().matches("[0-9a-f]{64}")) {
                    LocalImport.discard(old);
                }
            }
        }
        return key;
    }
}
