package com.aefyr.sai.backup2.impl.local;

import android.content.Context;
import android.net.Uri;
import android.os.Handler;
import android.os.HandlerThread;
import android.util.LruCache;

import androidx.documentfile.provider.DocumentFile;

import com.aefyr.sai.backup2.backuptask.config.SingleBackupTaskConfig;
import com.aefyr.sai.backup2.Backup;
import com.aefyr.sai.backup2.impl.MutableBackup;
import com.aefyr.sai.backup2.impl.components.SimpleBackupComponent;
import com.aefyr.sai.backup2.impl.components.StandardComponentTypes;
import com.aefyr.sai.backup2.impl.storage.ApksBackupStorage;
import com.aefyr.sai.installer.ApkSourceBuilder;
import com.aefyr.sai.model.apksource.ApkSource;
import com.aefyr.sai.model.common.PackageMeta;
import com.aefyr.sai.utils.VsiPackagePreflight;
import com.aefyr.sai.utils.Utils;
import com.aefyr.sai.utils.saf.SafUtils;

import java.io.InputStream;
import java.io.OutputStream;
import java.io.File;
import java.io.IOException;
import java.util.Collections;
import java.util.ArrayList;
import java.util.List;

public class LocalBackupStorage extends ApksBackupStorage implements LocalBackupStorageProvider.OnConfigChangeListener {
    private static final String TAG = "LocalBackupStorage";

    private LocalBackupStorageProvider mProvider;
    private final LruCache<String, Boolean> legacyApkNames = new LruCache<>(256);

    private Context mContext;

    private HandlerThread mWorkerHandlerThread;
    private Handler mWorkerHandler;

    LocalBackupStorage(LocalBackupStorageProvider provider, Context context) {
        super();

        mProvider = provider;
        mContext = context.getApplicationContext();

        mWorkerHandlerThread = new HandlerThread("LocalBackupStorage.Worker");
        mWorkerHandlerThread.start();
        mWorkerHandler = new Handler(mWorkerHandlerThread.getLooper());

        mProvider.addOnConfigChangeListener(this, mWorkerHandler);
    }

    @Override
    public String getStorageId() {
        return mProvider.getId();
    }

    @Override
    protected Context getContext() {
        return mContext;
    }

    @Override
    protected Uri createFileForTask(SingleBackupTaskConfig config) throws Exception {
        DocumentFile root = configuredRoot();
        DocumentFile directory = usesDownloads(root) ? backupsDirectory(root, true) : root;
        if (directory == null) throw new IOException("Cannot create Backups folder");
        Uri backupFileUri = LocalBackupUtils.createBackupFile(mContext, directory, config.packageMeta(), !config.exportMode());
        if (backupFileUri == null) {
            throw new Exception("Unable to create backup file");
        }

        return namespaceUri(backupFileUri);
    }

    @Override
    protected OutputStream openFileOutputStream(Uri uri) throws Exception {
        return mContext.getContentResolver().openOutputStream(deNamespaceUri(uri));
    }

    @Override
    protected InputStream openFileInputStream(Uri uri) throws Exception {
        return mContext.getContentResolver().openInputStream(deNamespaceUri(uri));
    }

    @Override
    protected void deleteFile(Uri uri) {
        uri = deNamespaceUri(uri);
        DocumentFile docFile = SafUtils.docFileFromSingleUriOrFileUri(mContext, uri);
        if (docFile != null)
            docFile.delete();
    }

    @Override
    protected long getFileSize(Uri uri) {
        uri = deNamespaceUri(uri);
        DocumentFile docFile = SafUtils.docFileFromSingleUriOrFileUri(mContext, uri);
        if (docFile != null)
            return docFile.length();

        return -1;
    }

    @Override
    public List<Uri> listBackupFiles() {
        List<Uri> uris = new ArrayList<>();
        DocumentFile root = configuredRoot();
        boolean downloads = usesDownloads(root);
        listFiles(root, uris, downloads);
        if (downloads) {
            DocumentFile subfolder = backupsDirectory(root, false);
            if (subfolder != null) listFiles(subfolder, uris, false);
        }
        return uris;
    }

    private DocumentFile configuredRoot() {
        DocumentFile dir = SafUtils.docFileFromTreeUriOrFileUri(mContext, getBackupDirUriOrThrow());
        if (dir == null || !dir.isDirectory() || !dir.canRead()) throw new IllegalStateException("Backup folder is unavailable");
        return dir;
    }

    private boolean usesDownloads(DocumentFile root) {
        Uri uri = root.getUri();
        if ("file".equals(uri.getScheme()))
            return android.os.Environment.getExternalStoragePublicDirectory(android.os.Environment.DIRECTORY_DOWNLOADS).equals(new File(uri.getPath()));
        return "com.android.externalstorage.documents".equals(uri.getAuthority()) &&
                "primary:Download".equals(android.provider.DocumentsContract.getTreeDocumentId(uri));
    }

    private synchronized DocumentFile backupsDirectory(DocumentFile root, boolean create) {
        DocumentFile subfolder = root.findFile("Backups");
        if (subfolder == null && create) subfolder = root.createDirectory("Backups");
        if (subfolder != null && !subfolder.isDirectory()) throw new IllegalStateException("Backups is not a directory");
        return subfolder;
    }

    private void listFiles(DocumentFile dir, List<Uri> uris, boolean legacyDownloads) {
        for (DocumentFile docFile : dir.listFiles()) {
            if (docFile.isDirectory())
                continue;

            String docName = docFile.getName();
            if (docName == null)
                continue;

            String docExt = Utils.getExtension(docName);
            if (!"apks".equalsIgnoreCase(docExt) && !"apk".equalsIgnoreCase(docExt))
                continue;
            // Ordinary downloads do not belong in the library. Recognise old
            // loose exports by their original VSI naming convention.
            if (legacyDownloads && "apk".equalsIgnoreCase(docExt) && !isLegacyExport(docFile, docName)) continue;
            uris.add(namespaceUri(docFile.getUri()));
        }
    }

    private boolean isLegacyExport(DocumentFile file, String name) {
        String format = mProvider.getBackupNameFormat();
        if ("NAME_PACKAGE_VERSION".equals(format) && !name.contains("_")) return false;
        long modified = file.lastModified();
        String key = file.getUri() + "|" + name + "|" + format + "|" + modified + "|" + file.length();
        Boolean known = modified > 0 ? legacyApkNames.get(key) : null;
        if (known != null) return known;
        try {
            VsiPackagePreflight.Result info = VsiPackagePreflight.analyze(mContext, file.getUri());
            PackageMeta meta = new PackageMeta.Builder(info.packageName)
                    .setLabel(info.appName).setVersionCode(info.versionCode).setVersionName(info.versionName).build();
            boolean matches = LocalBackupUtils.matchesLegacyApkName(mContext, name, meta);
            if (modified > 0) legacyApkNames.put(key, matches);
            return matches;
        } catch (Exception unavailable) {
            return false;
        }
    }

    @Override public Backup getBackupByUri(Uri uri) throws Exception {
        Uri file = deNamespaceUri(uri);
        DocumentFile doc = SafUtils.docFileFromSingleUriOrFileUri(mContext, file);
        if (doc == null || doc.getName() == null || !"apk".equalsIgnoreCase(Utils.getExtension(doc.getName())))
            return super.getBackupByUri(uri);
        VsiPackagePreflight.Result info = VsiPackagePreflight.analyze(mContext, file);
        MutableBackup backup = rawBackup(uri, doc);
        backup.pkg = info.packageName;
        backup.label = info.appName;
        backup.versionName = info.versionName;
        backup.versionCode = info.versionCode;
        if (info.icon != null) {
            File icon = Utils.createTempFileInCache(mContext, "ApksBackupStorage.Icons", "png");
            if (icon != null) {
                try {
                    Utils.saveDrawableAsPng(info.icon, icon);
                    backup.iconUri = wrapIconUri(uri, icon);
                } catch (Exception unavailable) { icon.delete(); }
            }
        }
        return backup;
    }

    private MutableBackup rawBackup(Uri uri, DocumentFile doc) {
        MutableBackup backup = new MutableBackup();
        backup.uri = uri;
        backup.exportTimestamp = doc.lastModified();
        backup.contentHash = getBackupFileHash(uri);
        backup.storageId = getStorageId();
        backup.components = Collections.singletonList(new SimpleBackupComponent(StandardComponentTypes.TYPE_APK_FILES, doc.length()));
        backup.iconUri = EMPTY_ICON;
        return backup;
    }

    @Override protected Backup readExportedApk(Uri uri, SingleBackupTaskConfig config) throws Exception {
        DocumentFile doc = SafUtils.docFileFromSingleUriOrFileUri(mContext, deNamespaceUri(uri));
        if (doc == null || !doc.exists()) throw new IOException("Exported APK unavailable");
        PackageMeta meta = config.packageMeta();
        MutableBackup backup = rawBackup(uri, doc);
        backup.pkg = meta.packageName;
        backup.label = meta.label;
        backup.versionName = meta.versionName;
        backup.versionCode = meta.versionCode;
        backup.isSplitApk = meta.hasSplits;
        if (meta.iconUri != null) {
            try {
                File icon = Utils.saveImageFromUriAsPng(mContext, meta.iconUri);
                if (icon != null) backup.iconUri = wrapIconUri(uri, icon);
            } catch (Exception unavailable) { android.util.Log.w(TAG, "Backup icon unavailable", unavailable); }
        }
        return backup;
    }

    @Override
    public String getBackupFileHash(Uri uri) {
        uri = deNamespaceUri(uri);
        DocumentFile docFile = SafUtils.docFileFromSingleUriOrFileUri(mContext, uri);
        if (docFile == null)
            throw new RuntimeException("wtf, doc file is null for uri " + uri);

        //Low budget hash
        return docFile.lastModified() + "/" + docFile.length();
    }

    @Override
    public boolean supportsApkExport() {
        return true;
    }

    @Override
    public void deleteBackup(Uri backupUri) {
        backupUri = deNamespaceUri(backupUri);
        DocumentFile docFile = SafUtils.docFileFromSingleUriOrFileUri(mContext, backupUri);
        if (docFile == null)
            return;

        if (!docFile.exists()) {
            notifyBackupRemoved(namespaceUri(backupUri));
        } else if (docFile.delete()) {
            notifyBackupRemoved(namespaceUri(backupUri));
        }
    }

    @Override
    public ApkSource createApkSource(Uri backupUri) {
        Uri source = deNamespaceUri(backupUri);
        String name = SafUtils.getFileNameFromContentUri(mContext, source);
        ApkSourceBuilder builder = new ApkSourceBuilder(mContext);
        return name != null && "apk".equalsIgnoreCase(Utils.getExtension(name))
                ? builder.fromApkContentUris(Collections.singletonList(source)).build()
                : builder.fromZipContentUri(source).build();
    }

    private Uri deNamespaceUri(Uri namespacedUri) {
        if (!getStorageId().equals(namespacedUri.getAuthority()))
            throw new IllegalArgumentException("Passed uri doesn't belong to this storage");

        return Uri.parse(namespacedUri.getQueryParameter("uri"));
    }

    private Uri namespaceUri(Uri uri) {
        return new Uri.Builder()
                .scheme("sbs")
                .authority(getStorageId())
                .appendQueryParameter("uri", uri.toString())
                .build();
    }

    private Uri getBackupDirUriOrThrow() throws IllegalStateException {
        Uri backupDirUri = mProvider.getBackupDirUri();
        if (backupDirUri == null) {
            throw new IllegalStateException("Backup dir uri is null, have you set up LocalBackupStorageProvider?");
        }

        return backupDirUri;
    }

    @Override
    public void onBackupDirChanged() {
        notifyStorageChanged();
    }
}
