package com.aefyr.sai.backup2.impl.local;

import android.annotation.SuppressLint;
import android.content.ContentResolver;
import android.content.Context;
import android.net.Uri;
import android.util.Log;

import androidx.annotation.Nullable;
import androidx.documentfile.provider.DocumentFile;

import com.aefyr.sai.model.common.PackageMeta;
import com.aefyr.sai.utils.BackupNameFormat;
import com.aefyr.sai.utils.DbgPreferencesHelper;
import com.aefyr.sai.utils.Utils;
import com.aefyr.sai.utils.saf.FileUtils;

import java.io.File;
import java.io.IOException;
import java.util.Objects;

public class LocalBackupUtils {
    private static final String TAG = "BackupUtils";

    /**
     * @param c
     * @param directory destination directory under the user's grant
     * @param packageMeta
     * @param apksFile     if true, created file will have .apks extension, otherwise - .apk
     * @return
     */
    @SuppressLint("DefaultLocale")
    @Nullable
    public static synchronized Uri createBackupFile(Context c, DocumentFile directory, PackageMeta packageMeta, boolean apksFile) {

        String extension = apksFile ? "apks" : "apk";

        Uri uri = directory.getUri();
        if (ContentResolver.SCHEME_FILE.equals(uri.getScheme())) {
            return createBackupUriViaFileIO(c, new File(Objects.requireNonNull(uri.getPath())), packageMeta, extension);
        } else if (ContentResolver.SCHEME_CONTENT.equals(uri.getScheme())) {
            return createBackupUriViaSaf(c, directory, packageMeta, extension);
        }

        return null;
    }

    @SuppressLint("DefaultLocale")
    @Nullable
    private static Uri createBackupUriViaFileIO(Context c, File backupsDir, PackageMeta packageMeta, String extension) {
        if (!backupsDir.exists() && !backupsDir.mkdir()) {
            Log.e(TAG, "Unable to mkdir:" + backupsDir.toString());
            return null;
        }

        String backupFileName = getFileNameForPackageMeta(c, packageMeta);

        File backupFile = new File(backupsDir, Utils.escapeFileName(String.format("%s.%s", backupFileName, extension)));
        int suffix = 0;
        while (backupFile.exists()) {
            suffix++;
            backupFile = new File(backupsDir, Utils.escapeFileName(String.format("%s(%d).%s", backupFileName, suffix, extension)));
        }

        try {
            if (!backupFile.createNewFile())
                return null;
        } catch (IOException e) {
            Log.e(TAG, "Unable to create backup file", e);
            return null;
        }

        return Uri.fromFile(backupFile);
    }

    @SuppressLint("DefaultLocale")
    @Nullable
    private static Uri createBackupUriViaSaf(Context c, DocumentFile backupDirFile, PackageMeta packageMeta, String extension) {
        String backupFileName = getFileNameForPackageMeta(c, packageMeta);

        String actualBackupFileName = String.format("%s.%s", backupFileName, extension);
        int suffix = 0;
        while (true) {
            if (backupDirFile.findFile(actualBackupFileName) == null)
                break;

            actualBackupFileName = String.format("%s(%d).%s", backupFileName, ++suffix, extension);
        }

        String mime = extension.equals("apk") ? "application/vnd.android.package-archive" : "application/x-apks";
        DocumentFile backupFile = backupDirFile.createFile(mime, FileUtils.buildValidFatFilename(actualBackupFileName));
        if (backupFile == null)
            return null;

        return backupFile.getUri();
    }

    private static String getFileNameForPackageMeta(Context c, PackageMeta packageMeta) {
        String backupFileName = BackupNameFormat.format(LocalBackupStorageProvider.getInstance(c).getBackupNameFormat(), packageMeta);
        if (DbgPreferencesHelper.getInstance(c).shouldReplaceDots())
            backupFileName = backupFileName.replace('.', ',');

        if (backupFileName.length() > 160)
            backupFileName = backupFileName.substring(0, 160);

        return Utils.escapeFileName(backupFileName);
    }

    static boolean matchesLegacyApkName(Context context, String name, PackageMeta meta) {
        String format = LocalBackupStorageProvider.getInstance(context).getBackupNameFormat();
        for (String template : new String[]{format, "NAME_PACKAGE_VERSION"}) {
            String marker = "vsistamphere";
            String stem = BackupNameFormat.format(template.replace("TIMESTAMP", marker), meta);
            for (String variant : new String[]{stem, stem.replace('.', ',')}) {
                String safe = FileUtils.buildValidFatFilename(Utils.escapeFileName(variant.substring(0, Math.min(160, variant.length()))));
                String pattern = java.util.regex.Pattern.quote(safe).replace(marker, "\\E[0-9]+\\Q");
                if (name.matches(pattern + "(?:\\([0-9]+\\))?\\.apk")) return true;
            }
        }
        return false;
    }
}
