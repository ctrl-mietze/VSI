package com.aefyr.sai.utils;

import android.content.ContentResolver;
import android.content.Context;
import android.database.Cursor;
import android.net.Uri;
import android.os.Build;
import android.os.Environment;
import android.os.ParcelFileDescriptor;
import android.provider.DocumentsContract;
import android.provider.OpenableColumns;
import android.system.Os;
import android.system.OsConstants;
import android.system.StructStat;

import com.aefyr.sai.R;
import com.android.apksig.ApkVerifier;
import com.android.apksig.apk.ApkUtils;
import com.android.apksig.internal.apk.AndroidBinXmlParser;
import com.android.apksig.util.DataSources;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.RandomAccessFile;
import java.security.DigestInputStream;
import java.security.MessageDigest;
import java.util.Arrays;

public final class VsiExternalApk {
    public final File file;
    public final VsiPackagePreflight.Result info;
    private final Uri source;
    private final byte[] digest;

    private VsiExternalApk(File file, Uri source, byte[] digest, VsiPackagePreflight.Result info) {
        this.file = file;
        this.source = source;
        this.digest = digest;
        this.info = info;
    }

    public static VsiExternalApk open(Context context, Uri uri) throws Exception {
        if ("file".equals(uri.getScheme())) {
            File path = new File(uri.getPath()).getCanonicalFile();
            String root = Environment.getExternalStorageDirectory().getCanonicalPath() + File.separator;
            if (!path.getPath().startsWith(root) || !path.isFile())
                throw new IOException(context.getString(R.string.vsi_external_wrong_source));
            uri = Uri.fromFile(path);
        } else if (!"content".equals(uri.getScheme())) {
            throw new IOException(context.getString(R.string.vsi_external_wrong_source));
        }
        // Analyze and install the very same bytes. Provider grants and lengths can be temporary.
        File staged = File.createTempFile("vsi-open-", ".apk", context.getCacheDir());
        try {
            MessageDigest hash = MessageDigest.getInstance("SHA-256");
            try (InputStream input = openStream(context, uri);
                 DigestInputStream checked = new DigestInputStream(input, hash);
                 FileOutputStream out = new FileOutputStream(staged)) {
                IOUtils.copyStream(checked, out);
            }
            return new VsiExternalApk(staged, uri, hash.digest(), VsiPackagePreflight.analyzeFile(context, staged));
        } catch (Exception e) {
            staged.delete();
            throw e;
        }
    }

    private static InputStream openStream(Context c, Uri uri) throws IOException {
        InputStream input = c.getContentResolver().openInputStream(uri);
        if (input == null) throw new IOException(c.getString(R.string.vsi_external_wrong_source));
        return input;
    }

    public boolean isReinstallCandidate(Context context) {
        if (!info.hasSignatureConflict() || info.installedSystemApp
                || context.getPackageName().equals(info.packageName)) return false;
        try {
            return isSignedStandaloneApk();
        } catch (Exception invalidApk) {
            return false;
        }
    }

    public static boolean targetsCurrentUser(Context context) {
        int targetUser = PreferencesHelper.getInstance(context).getTargetUserId();
        return targetUser < 0 || targetUser == android.os.Process.myUid() / 100000;
    }

    private boolean isSignedStandaloneApk() throws Exception {
        int sdk = Build.VERSION.SDK_INT;
        if (info.minSdk > sdk) return false;
        ApkVerifier.Result signature = new ApkVerifier.Builder(file)
                .setMinCheckedPlatformVersion(sdk)
                .setMaxCheckedPlatformVersion(sdk)
                .build().verify();
        if (!signature.isVerified() || signature.getSignerCertificates().isEmpty()) return false;

        // A signed bundle split or a base that requires splits cannot install by itself.
        try (RandomAccessFile apk = new RandomAccessFile(file, "r")) {
            AndroidBinXmlParser manifest = new AndroidBinXmlParser(
                    ApkUtils.getAndroidManifest(DataSources.asDataSource(apk)));
            while (manifest.next() != AndroidBinXmlParser.EVENT_END_DOCUMENT) {
                if (manifest.getEventType() != AndroidBinXmlParser.EVENT_START_ELEMENT) continue;
                String element = manifest.getName();
                if ("uses-split".equals(element)) return false;
                if (!"manifest".equals(element) && !"application".equals(element)) continue;
                for (int i = 0; i < manifest.getAttributeCount(); i++) {
                    String attribute = manifest.getAttributeName(i);
                    if ("split".equals(attribute) && "manifest".equals(element)
                            && !manifest.getAttributeStringValue(i).isEmpty()) return false;
                    if ("isSplitRequired".equals(attribute) && manifest.getAttributeBooleanValue(i)) return false;
                }
            }
        }
        return true;
    }

    public void deleteOriginal(Context c) throws Exception {
        ContentResolver resolver = c.getContentResolver();
        try (InputStream in = openStream(c, source)) {
            if (!Arrays.equals(digest, IOUtils.hashStream(in, MessageDigest.getInstance("SHA-256"))))
                throw new IOException(c.getString(R.string.vsi_external_source_changed));
        }
        if ("file".equals(source.getScheme())) {
            if (new File(source.getPath()).delete()) return;
        } else {
            try {
                if (DocumentsContract.isDocumentUri(c, source)) {
                    if (DocumentsContract.deleteDocument(resolver, source)) return;
                } else if (isSingleFileItem(source) && resolver.delete(source, null, null) == 1) {
                    return;
                }
            } catch (SecurityException | UnsupportedOperationException | IllegalArgumentException ignored) {
                // My Files commonly grants read access only. Try an existing SAF grant below.
            }
        }
        String name = displayName(resolver);
        String document = primaryDocumentId(c, name);
        if (name != null && !name.isEmpty() && !name.contains("/") && !name.equals(".") && !name.equals("..")) {
            for (android.content.UriPermission grant : resolver.getPersistedUriPermissions()) {
                Uri tree = grant.getUri();
                if (!grant.isWritePermission() || !"com.android.externalstorage.documents".equals(tree.getAuthority())
                        || !DocumentsContract.isTreeUri(tree)) continue;
                String dir = DocumentsContract.getTreeDocumentId(tree);
                String prefix = dir + (dir.endsWith(":") ? "" : "/");
                String id = document != null ? document : prefix + name;
                if (!id.startsWith(prefix)) continue;
                Uri candidate = DocumentsContract.buildDocumentUriUsingTree(tree, id);
                // Only use a previously granted location for the very same source file.
                boolean identical = sameFile(resolver, source, candidate);
                if (!identical && document != null) {
                    // Providers may return different FUSE descriptors for the same real path.
                    // The known provider supplied the exact primary document ID. Verify its
                    // bytes as well before deleting it through the user's writable tree.
                    try (InputStream in = openStream(c, candidate)) {
                        identical = Arrays.equals(digest, IOUtils.hashStream(in, MessageDigest.getInstance("SHA-256")));
                    } catch (IOException | SecurityException inaccessible) {
                        continue;
                    }
                }
                if (identical && DocumentsContract.deleteDocument(resolver, candidate))
                    return;
            }
        }
        throw new IOException(c.getString(R.string.vsi_external_read_only));
    }

    private String primaryDocumentId(Context c, String name) {
        if (name == null) return null;
        if ("com.android.externalstorage.documents".equals(source.getAuthority())
                && DocumentsContract.isDocumentUri(c, source)) return DocumentsContract.getDocumentId(source);
        String root = Environment.getExternalStorageDirectory().getAbsolutePath() + "/";
        String path = source.getPath();
        if ("file".equals(source.getScheme()) && path != null && path.startsWith(root))
            return "primary:" + path.substring(root.length());
        if (!isSingleFileItem(source)) return null;
        // A provider URI may point into a subdirectory of the selected Download tree.
        try (Cursor cur = c.getContentResolver().query(source, new String[]{"_data"}, null, null, null)) {
            if (cur != null && cur.moveToFirst()) {
                String actual = cur.getString(0);
                if (actual != null && actual.startsWith(root) && new File(actual).getName().equals(name))
                    return "primary:" + actual.substring(root.length());
            }
        } catch (RuntimeException ignored) {
            // Some Samsung FileProvider versions only expose the path in the URI.
        }
        if ("com.sec.android.app.myfiles.fileprovider".equalsIgnoreCase(source.getAuthority()) && path != null) {
            int offset = path.indexOf(root);
            if (offset >= 0) return "primary:" + path.substring(offset + root.length());
            // Samsung My Files on One UI exposes /device_storage/<user>/Download/...
            String prefix = "/device_storage/" + Environment.getExternalStorageDirectory().getName() + "/";
            if (path.startsWith(prefix) && name.equals(source.getLastPathSegment())) {
                String relative = path.substring(prefix.length());
                for (String segment : relative.split("/"))
                    if (segment.isEmpty() || ".".equals(segment) || "..".equals(segment)) return null;
                return "primary:" + relative;
            }
        }
        return null;
    }

    private static boolean isSingleFileItem(Uri uri) {
        String authority = uri.getAuthority();
        String leaf = uri.getLastPathSegment();
        if (leaf == null) return false;
        if ("media".equals(authority) || "downloads".equals(authority)) return leaf.matches("[0-9]+");
        return "com.sec.android.app.myfiles.fileprovider".equalsIgnoreCase(authority)
                && leaf.toLowerCase(java.util.Locale.ROOT).endsWith(".apk");
    }

    private String displayName(ContentResolver resolver) {
        if ("file".equals(source.getScheme())) return new File(source.getPath()).getName();
        try (Cursor cursor = resolver.query(source, new String[]{OpenableColumns.DISPLAY_NAME}, null, null, null)) {
            return cursor != null && cursor.moveToFirst() ? cursor.getString(0) : null;
        } catch (RuntimeException e) {
            return null;
        }
    }

    private static boolean sameFile(ContentResolver resolver, Uri first, Uri second) {
        try (ParcelFileDescriptor a = resolver.openFileDescriptor(first, "r");
             ParcelFileDescriptor b = resolver.openFileDescriptor(second, "r")) {
            if (a == null || b == null) return false;
            StructStat x = Os.fstat(a.getFileDescriptor());
            StructStat y = Os.fstat(b.getFileDescriptor());
            return OsConstants.S_ISREG(x.st_mode) && x.st_ino != 0 && x.st_dev == y.st_dev && x.st_ino == y.st_ino;
        } catch (Exception e) {
            return false;
        }
    }
}
