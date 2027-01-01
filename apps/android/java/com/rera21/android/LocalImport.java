package com.rera21.android;

import android.content.ContentResolver;
import android.content.Context;
import android.content.res.AssetFileDescriptor;
import android.database.Cursor;
import android.net.Uri;
import android.os.Bundle;
import android.os.CancellationSignal;
import android.provider.DocumentsContract;
import android.provider.DocumentsContract.Document;
import android.provider.OpenableColumns;

import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.FileVisitResult;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.Path;
import java.nio.file.SimpleFileVisitor;
import java.nio.file.StandardOpenOption;
import java.nio.file.attribute.BasicFileAttributes;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.HashSet;
import java.util.Locale;
import java.util.Set;
import java.util.TreeMap;

/** Copy the selected documents off the UI thread using a temporary read grant. */
final class LocalImport {
    static final class Failure extends IOException {
        final int messageId;
        Failure(int messageId) { this.messageId = messageId; }
    }

    private static final String[] CHILDREN = {
        Document.COLUMN_DOCUMENT_ID, Document.COLUMN_DISPLAY_NAME, Document.COLUMN_MIME_TYPE
    };
    // The library limits each resource to 1 GiB. A mod transaction must fit ZIP32.
    private static final long FILE_LIMIT = 1L << 30;
    private static boolean sessionStarted;
    private final Path files;
    private final ContentResolver resolver;
    private final CancellationSignal cancel;
    private final byte[] buffer = new byte[128 * 1024];
    private final Set<String> visited = new HashSet<>();
    private final TreeMap<Path, byte[]> manifest = new TreeMap<>();
    private long remaining = 0xffff_ffffL;
    private int entries = 10_000;

    LocalImport(Context context, CancellationSignal signal) {
        files = context.getFilesDir().toPath();
        resolver = context.getContentResolver();
        cancel = signal;
    }

    private static String component(String name) throws IOException {
        if (name == null || name.isEmpty() || ".".equals(name) || "..".equals(name)
                || name.indexOf('/') >= 0 || name.indexOf('\\') >= 0 || name.indexOf(0) >= 0) {
            throw new IOException("Invalid document name");
        }
        return name;
    }

    private static void checkResults(Cursor cursor) throws IOException {
        if (cursor == null) throw new IOException("No documents returned");
        Bundle extras = cursor.getExtras();
        if (extras != null && (extras.getBoolean(DocumentsContract.EXTRA_LOADING)
                || extras.containsKey(DocumentsContract.EXTRA_ERROR))) {
            throw new Failure(R.string.documents_unavailable);
        }
    }

    private String displayName(Uri document) throws IOException {
        String[] columns = {OpenableColumns.DISPLAY_NAME};
        try (Cursor row = resolver.query(document, columns, null, null, null, cancel)) {
            checkResults(row);
            if (!row.moveToFirst()) throw new IOException("Cannot get document name");
            return component(row.getString(0));
        }
    }

    static Path privateFolder(Path parent, String name) throws IOException {
        Path path = parent.resolve(name);
        if (!Files.isDirectory(path, LinkOption.NOFOLLOW_LINKS)) Files.createDirectory(path);
        return path;
    }

    // ZIPs may still be queued by the client when an Activity is recreated.
    // Clear these and interrupted transactions only once per process.
    static synchronized Path session(Path files) throws IOException {
        Path path = files.resolve(".picker");
        if (!sessionStarted) {
            discard(path);
            Files.createDirectory(path);
            sessionStarted = true;
        }
        return path;
    }

    // Accept data documents in the general picker. The client validates contents
    // and applies the selected game's profile and format limits on import.
    private static boolean gameData(String name) {
        int dot = name.lastIndexOf('.');
        if (dot < 1) return false;
        switch (name.substring(dot + 1)) {
            case "map": case "mpr": case "yrm": case "mmx":
            case "mix": case "ini": case "pal": case "shp": case "sha":
            case "vxl": case "hva": case "tem": case "sno": case "urb":
            case "ubn": case "lun": case "des": case "tmp": case "pcx":
            case "csf": case "fnt": case "idx": case "bag": case "wav":
            case "pkt": case "bik":
                return true;
            default:
                return name.equals("subtitle.txt") || name.equals("subtitlemd.txt");
        }
    }

    Path stage(Uri uri, boolean tree, boolean zipOnly) throws IOException {
        if (!ContentResolver.SCHEME_CONTENT.equals(uri.getScheme()) || uri.getAuthority() == null) {
            throw new IOException("Expected a document URI");
        }
        String id = tree ? DocumentsContract.getTreeDocumentId(uri) : null;
        String name = displayName(tree ? DocumentsContract.buildDocumentUriUsingTree(uri, id) : uri);
        String lower = name.toLowerCase(Locale.ROOT);
        boolean archive = !tree && lower.endsWith(".zip");
        if (!tree && !archive && (zipOnly || !gameData(lower))) {
            throw new Failure(zipOnly ? R.string.zip_required : R.string.wrong_type);
        }
        Path work = session(files);
        Path target = tree || lower.endsWith(".mix")
                ? privateFolder(privateFolder(files, "RERA21"), "imports") : work;
        Path root = Files.createTempDirectory(work, "source-");
        try {
            Path selected = root.resolve(name);
            if (tree) {
                folder(uri, id, selected, 0);
            } else {
                // A general ZIP may contain a mod. The client validates game ZIPs separately.
                copy(uri, selected, archive && !zipOnly ? remaining : FILE_LIMIT);
            }
            cancel.throwIfCanceled();
            return publish(root, target, name, manifest);
        } finally {
            if (Files.exists(root, LinkOption.NOFOLLOW_LINKS)) discard(root);
        }
    }

    private void folder(Uri tree, String id, Path target, int depth) throws IOException {
        cancel.throwIfCanceled();
        if (depth > 6 || !visited.add(id)) throw new IOException("Invalid folder hierarchy");
        Files.createDirectory(target);
        manifest.put(target, new byte[0]);
        Uri children = DocumentsContract.buildChildDocumentsUriUsingTree(tree, id);
        Set<String> names = new HashSet<>();
        try (Cursor rows = resolver.query(children, CHILDREN, null, null, null, cancel)) {
            checkResults(rows);
            while (rows.moveToNext()) {
                cancel.throwIfCanceled();
                String child = rows.getString(0);
                String name = component(rows.getString(1));
                if (--entries < 0 || child == null || !names.add(name.toLowerCase(Locale.ROOT))) {
                    throw new IOException("Too many or ambiguous entries");
                }
                Path path = target.resolve(name);
                if (Document.MIME_TYPE_DIR.equals(rows.getString(2))) {
                    folder(tree, child, path, depth + 1);
                } else {
                    copy(DocumentsContract.buildDocumentUriUsingTree(tree, child), path, FILE_LIMIT);
                }
            }
            checkResults(rows);
        }
    }

    private void copy(Uri document, Path path, long limit) throws IOException {
        cancel.throwIfCanceled();
        try (AssetFileDescriptor source = resolver.openAssetFileDescriptor(document, "r", cancel)) {
            if (source == null) throw new IOException("Cannot open document");
            long declared = source.getLength();
            if (declared > Math.min(limit, remaining)) throw new Failure(R.string.too_large);
            MessageDigest digest = sha256();
            long size = 0;
            try (InputStream in = source.createInputStream();
                 OutputStream out = Files.newOutputStream(path, StandardOpenOption.CREATE_NEW,
                         StandardOpenOption.WRITE, LinkOption.NOFOLLOW_LINKS)) {
                int n;
                while ((n = in.read(buffer)) != -1) {
                    cancel.throwIfCanceled();
                    remaining -= n;
                    size += n;
                    if (remaining < 0 || size > limit) throw new Failure(R.string.too_large);
                    digest.update(buffer, 0, n);
                    out.write(buffer, 0, n);
                }
            }
            if (declared >= 0 && size != declared) throw new Failure(R.string.documents_unavailable);
            manifest.put(path, digest.digest());
        }
    }

    static MessageDigest sha256() {
        try {
            return MessageDigest.getInstance("SHA-256");
        } catch (NoSuchAlgorithmException impossible) {
            throw new AssertionError(impossible);
        }
    }

    // Provider iteration order may change. Use sorted relative names and digests
    // to reuse exact copies without replacing previously linked sources.
    private static synchronized Path publish(Path root, Path target, String name,
            TreeMap<Path, byte[]> entries) throws IOException {
        MessageDigest digest = sha256();
        entries.forEach((path, hash) -> {
            digest.update(root.relativize(path).toString().getBytes(StandardCharsets.UTF_8));
            digest.update((byte) 0);
            digest.update((byte) hash.length);
            digest.update(hash);
        });
        String key = java.util.Base64.getUrlEncoder().withoutPadding().encodeToString(digest.digest());
        Path slot = target.resolve(key);
        if (Files.isDirectory(slot, LinkOption.NOFOLLOW_LINKS)) {
            for (Path path : entries.keySet()) {
                Path saved = slot.resolve(root.relativize(path));
                if (!(entries.get(path).length == 0
                        ? Files.isDirectory(saved, LinkOption.NOFOLLOW_LINKS)
                        : Files.isRegularFile(saved, LinkOption.NOFOLLOW_LINKS))) {
                    throw new IOException("Invalid import slot");
                }
            }
        } else {
            Files.move(root, slot);
        }
        return slot.resolve(name);
    }

    static void discard(Path root) {
        try {
            Files.walkFileTree(root, new SimpleFileVisitor<Path>() {
                @Override public FileVisitResult visitFile(Path file, BasicFileAttributes attrs)
                        throws IOException {
                    Files.delete(file);
                    return FileVisitResult.CONTINUE;
                }
                @Override public FileVisitResult postVisitDirectory(Path dir, IOException failure)
                        throws IOException {
                    if (failure != null) throw failure;
                    Files.delete(dir);
                    return FileVisitResult.CONTINUE;
                }
            });
        } catch (IOException ignored) {
            // Unpublished transactions are retried on the next cold start.
        }
    }
}
