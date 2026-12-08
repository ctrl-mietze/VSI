package com.aefyr.sai.utils;

import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.ApplicationInfo;
import android.content.pm.PackageManager;
import android.content.pm.ResolveInfo;
import android.net.Uri;
import android.os.Looper;
import android.os.Process;

import com.aefyr.sai.shell.Shell;
import com.aefyr.sai.shell.SuShell;

import java.lang.reflect.Method;
import java.util.ArrayList;
import java.util.List;

/** Uses Android's per-intent preferred activity mechanism, scoped to APKs. */
public final class VsiApkDefault {
    private static final String APK = "application/vnd.android.package-archive";
    private static final int FLAGS = PackageManager.MATCH_DEFAULT_ONLY;

    private VsiApkDefault() {}

    private static Intent sample(String action, String scheme) {
        String path = "content".equals(scheme) ? "content://media/external/file/1" : "file:///sdcard/Download/VSI.apk";
        return new Intent(action).setDataAndType(Uri.parse(path), APK).addCategory(Intent.CATEGORY_DEFAULT);
    }

    private static boolean systemInstaller(ResolveInfo info) {
        if (info == null || info.activityInfo == null || info.activityInfo.applicationInfo == null) return false;
        int flags = info.activityInfo.applicationInfo.flags;
        return (flags & (ApplicationInfo.FLAG_SYSTEM | ApplicationInfo.FLAG_UPDATED_SYSTEM_APP)) != 0
                && VsiSystemInstallerResolver.commonInstallerPackages().contains(info.activityInfo.packageName);
    }

    public static boolean isSelected(Context c) {
        return systemInstaller(c.getPackageManager().resolveActivity(sample(Intent.ACTION_VIEW, "content"), FLAGS));
    }

    public static Shell.Result set(Context c, boolean enable) {
        SuShell shell = SuShell.getInstance();
        String apkPath = shell.makeLiteral(c.getApplicationInfo().sourceDir);
        return shell.exec(new Shell.Command("CLASSPATH=" + apkPath, "/system/bin/app_process", "/system/bin",
                VsiApkDefault.class.getName(), enable ? "on" : "off",
                String.valueOf(Process.myUid() / 100000)));
    }

    /** Root is provided by the owner's existing su grant. Android enforces permission on each API. */
    public static void main(String[] args) {
        try {
            if (args.length != 2 || !("on".equals(args[0]) || "off".equals(args[0])) || Process.myUid() != 0)
                throw new IllegalStateException("Root required");
            int user = Integer.parseInt(args[1]);
            if (user != Process.myUid() / 100000)
                throw new IllegalStateException("This root backend can change APK defaults only for the owner profile.");
            if (Looper.myLooper() == null) Looper.prepareMainLooper();
            Class<?> thread = Class.forName("android.app.ActivityThread");
            Object at = thread.getMethod("systemMain").invoke(null);
            Context context = (Context) thread.getMethod("getSystemContext").invoke(at);
            Object service = thread.getMethod("getPackageManager").invoke(null);
            Class<?> api = Class.forName("android.content.pm.IPackageManager");
            Method add = api.getMethod("addPreferredActivity", IntentFilter.class, int.class,
                    ComponentName[].class, ComponentName.class, int.class, boolean.class);
            Method once = api.getMethod("setLastChosenActivity", Intent.class, String.class, int.class,
                    IntentFilter.class, int.class, ComponentName.class);
            boolean enable = "on".equals(args[0]);
            PackageManager pm = context.getPackageManager();
            List<Choice> changed = new ArrayList<>();
            try {
                for (String action : new String[]{Intent.ACTION_VIEW, Intent.ACTION_INSTALL_PACKAGE}) {
                    for (String scheme : new String[]{"content", "file"}) {
                        Choice choice = new Choice(pm, action, scheme);
                        if (choice.target == null || choice.candidates.length < 2) continue;
                        boolean wasDefault = systemInstaller(pm.resolveActivity(choice.intent, FLAGS));
                        if (wasDefault == enable) continue;
                        choice.apply(service, add, once, user, enable);
                        changed.add(choice);
                    }
                }
                if (isSelected(context) != enable)
                    throw new IllegalStateException("Android did not apply the requested APK default.");
            } catch (Exception failure) {
                for (int i = changed.size() - 1; i >= 0; i--)
                    changed.get(i).apply(service, add, once, user, !enable);
                throw failure;
            }
            System.out.println(enable ? "APK_DEFAULT_ON" : "APK_DEFAULT_OFF");
            System.exit(0);
        } catch (Throwable failure) {
            Throwable cause = failure.getCause() == null ? failure : failure.getCause();
            System.err.println(cause.toString());
            System.exit(1);
        }
    }

    private static final class Choice {
        final Intent intent;
        final IntentFilter filter;
        final ComponentName[] candidates;
        ComponentName target;
        int match;

        Choice(PackageManager pm, String action, String scheme) throws Exception {
            intent = sample(action, scheme);
            List<ResolveInfo> infos = pm.queryIntentActivities(intent, FLAGS);
            List<ComponentName> names = new ArrayList<>();
            for (ResolveInfo info : infos) {
                ComponentName name = new ComponentName(info.activityInfo.packageName, info.activityInfo.name);
                names.add(name);
                match = Math.max(match, info.match);
                if (target == null && systemInstaller(info)) target = name;
            }
            candidates = names.toArray(new ComponentName[0]);
            filter = new IntentFilter(action);
            filter.addCategory(Intent.CATEGORY_DEFAULT);
            filter.addDataType(APK);
            filter.addDataScheme(scheme);
        }

        void apply(Object service, Method add, Method once, int user, boolean enable) throws Exception {
            if (enable) add.invoke(service, filter, match, candidates, target, user, true);
            else once.invoke(service, intent, APK, FLAGS, filter, match, target);
        }
    }
}
