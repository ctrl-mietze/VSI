package com.aefyr.sai.utils;

import android.content.Context;
import android.content.pm.ApplicationInfo;

import com.aefyr.sai.R;
import com.aefyr.sai.shell.Shell;
import com.aefyr.sai.shell.SuShell;

import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.util.zip.ZipEntry;
import java.util.zip.ZipOutputStream;

/** Builds a data-only module from a package already accepted by Android. */
public final class VsiSystemAppModule {
    private VsiSystemAppModule() {}

    public static String manager(Context c) throws IOException {
        SuShell shell = SuShell.getInstance();
        Shell.Result result = shell.exec(new Shell.Command(
                "if [ -x /data/adb/ksud ]; then echo ksu; elif command -v magisk >/dev/null; then echo magisk; fi"));
        if (result.isSuccessful() && ("ksu".equals(result.out) || "magisk".equals(result.out)))
            return result.out;
        throw new IOException(c.getString(R.string.vsi_external_system_unavailable));
    }

    public static void stage(Context c, ApplicationInfo app, String manager) throws Exception {
        String pkg = app.packageName;
        if (!pkg.matches("[A-Za-z][A-Za-z0-9_]*(\\.[A-Za-z][A-Za-z0-9_]*)+")
                || (app.flags & ApplicationInfo.FLAG_SYSTEM) != 0)
            throw new IOException(c.getString(R.string.vsi_external_system_existing));
        File module = File.createTempFile("vsi-system-", ".zip", c.getCacheDir());
        try {
            String path = "system/app/VSI_" + pkg + "/";
            try (ZipOutputStream zip = new ZipOutputStream(new FileOutputStream(module))) {
                zip.setLevel(0);
                zip.putNextEntry(new ZipEntry("module.prop"));
                String metadata = "id=vsi_app_" + pkg + "\nname=VSI - " + pkg
                        + "\nversion=1\nversionCode=1\nauthor=VSI\ndescription=System app: " + pkg + "\n";
                zip.write(metadata.getBytes(StandardCharsets.UTF_8));
                zip.closeEntry();
                addApk(zip, path + "base.apk", app.publicSourceDir);
                if (app.splitPublicSourceDirs != null) {
                    int i = 0;
                    for (String split : app.splitPublicSourceDirs)
                        addApk(zip, path + "split_" + i++ + ".apk", split);
                }
            }
            SuShell shell = SuShell.getInstance();
            String archive = shell.makeLiteral(module.getAbsolutePath());
            Shell.Command install = "ksu".equals(manager)
                    ? new Shell.Command("/data/adb/ksud", "module", "install", archive)
                    : new Shell.Command("magisk", "--install-module", archive);
            Shell.Result result = shell.exec(install);
            if (!result.isSuccessful()) {
                String error = (result.err.isEmpty() ? result.out : result.err).trim();
                throw new IOException(error.isEmpty() ? c.getString(R.string.vsi_external_system_unavailable) : error);
            }
        } finally {
            module.delete();
        }
    }

    private static void addApk(ZipOutputStream zip, String entry, String apk) throws IOException {
        zip.putNextEntry(new ZipEntry(entry));
        try (FileInputStream in = new FileInputStream(apk)) {
            IOUtils.copyStream(in, zip);
        }
        zip.closeEntry();
    }
}
