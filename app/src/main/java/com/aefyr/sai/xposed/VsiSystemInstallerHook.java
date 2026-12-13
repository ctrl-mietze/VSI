package com.aefyr.sai.xposed;

import android.app.Activity;
import android.content.Context;
import android.database.Cursor;
import android.net.Uri;
import android.os.SystemClock;

import com.aefyr.sai.BuildConfig;
import com.aefyr.sai.utils.VsiAppMode;
import com.aefyr.sai.utils.VsiSystemInstallerResolver;

import java.lang.reflect.Field;
import java.util.concurrent.ConcurrentHashMap;

import de.robv.android.xposed.IXposedHookLoadPackage;
import de.robv.android.xposed.XC_MethodHook;
import de.robv.android.xposed.XC_MethodReplacement;
import de.robv.android.xposed.XposedBridge;
import de.robv.android.xposed.XposedHelpers;
import de.robv.android.xposed.callbacks.XC_LoadPackage;
import de.robv.android.xposed.callbacks.XCallback;

public class VsiSystemInstallerHook implements IXposedHookLoadPackage {

    public static final String EXTRA_FROM_SYSTEM_HOOK =
            "ctrl.mietze.vsi.extra.FROM_SYSTEM_INSTALLER_HOOK";
    public static final String EXTRA_BYPASS_SYSTEM_HOOK =
            "ctrl.mietze.vsi.extra.BYPASS_SYSTEM_INSTALLER_HOOK";

    private static final long CONFIG_CACHE_MS = 1000L;

    private static final ConcurrentHashMap<String, Boolean> HOOKED_INSTALLER_PROCESSES =
            new ConcurrentHashMap<>();
    private static volatile long sLastSystemConfigReadRealtime;
    private static volatile HookConfig sCachedSystemConfig = new HookConfig();

    @Override
    public void handleLoadPackage(XC_LoadPackage.LoadPackageParam lpparam) {
        if (BuildConfig.APPLICATION_ID.equals(lpparam.packageName)) {
            hookVsiRuntimeProbe(lpparam.classLoader);
            return;
        }

        if ("android".equals(lpparam.packageName)) {
            // Do not register installer-policy hooks inside system_server.
            // Provider lookups during package verification can deadlock PMS/AMS/AppOps.
            // Keep the platform installation and version checks unchanged.
            return;
        }

        if (!VsiSystemInstallerResolver.looksLikeInstallerPackage(lpparam.packageName))
            return;

        hookInstallerDialogs(lpparam.packageName, lpparam.processName);
    }

    private void hookVsiRuntimeProbe(ClassLoader classLoader) {
        Class<?> probeClass = XposedHelpers.findClassIfExists(
                "com.aefyr.sai.xposed.VsiXposedRuntimeProbe",
                classLoader
        );
        if (probeClass == null)
            return;

        XposedHelpers.findAndHookMethod(
                probeClass,
                "isActive",
                XC_MethodReplacement.returnConstant(true)
        );
        XposedBridge.log("VSI: Xposed/Vector runtime probe active");
    }

    private void hookInstallerDialogs(String packageName, String processName) {
        String key = packageName + ":" + processName;
        if (HOOKED_INSTALLER_PROCESSES.putIfAbsent(key, true) != null)
            return;

        XposedHelpers.findAndHookMethod(android.app.Dialog.class, "show", new XC_MethodHook() {
            @Override
            protected void afterHookedMethod(MethodHookParam param) {
                if (param.hasThrowable())
                    return;
                android.app.Dialog dialog = (android.app.Dialog) param.thisObject;
                try {
                    Activity owner = SystemInstallerDialogStyle.installActivity(dialog);
                    if (owner != null && packageName.equals(owner.getPackageName())
                            && readConfig(owner).enabled
                            && !SystemInstallerDialogStyle.showVsiActions(owner, dialog))
                        SystemInstallerDialogStyle.apply(dialog);
                } catch (RuntimeException e) {
                    XposedBridge.log("VSI: could not style the install dialog: " + e);
                }
            }
        });
    }

    private void hookSystemServerPolicies(ClassLoader classLoader) {
        hookPackageInstallerService(classLoader);
        hookDowngradeHelpers(classLoader);
    }

    private void hookPackageInstallerService(ClassLoader classLoader) {
        Class<?> clazz = XposedHelpers.findClassIfExists(
                "com.android.server.pm.PackageInstallerService",
                classLoader
        );
        if (clazz == null)
            return;

        XposedBridge.hookAllMethods(clazz, "createSession", new XC_MethodHook() {
            @Override
            protected void beforeHookedMethod(MethodHookParam param) {
                HookConfig config = getSystemConfig(classLoader);
                if (!isRootXposed(config))
                    return;

                if (config.allowDowngrade) {
                    Object params = param.args != null && param.args.length > 0
                            ? param.args[0]
                            : null;
                    if (params != null) {
                        try {
                            Field field = params.getClass().getDeclaredField("installFlags");
                            field.setAccessible(true);
                            int flags = field.getInt(params);
                            field.setInt(params, flags | 0x00000082);
                            if (config.verbose)
                                XposedBridge.log("VSI: injected downgrade install flags");
                        } catch (Throwable t) {
                            if (config.verbose)
                                XposedBridge.log("VSI: unable to inject downgrade flags: " + t);
                        }
                    }
                }
            }
        });
    }

    private void hookDowngradeHelpers(ClassLoader classLoader) {
        String[] classes = new String[]{
                "com.android.server.pm.InstallPackageHelper",
                "com.android.server.pm.PackageManagerServiceUtils",
                "com.android.server.pm.PackageManagerService"
        };

        String[] methods = new String[]{
                "checkDowngrade",
                "isDowngradePermitted"
        };

        for (String className : classes) {
            Class<?> clazz = XposedHelpers.findClassIfExists(className, classLoader);
            if (clazz == null)
                continue;

            for (String methodName : methods) {
                XposedBridge.hookAllMethods(clazz, methodName, new XC_MethodHook() {
                    @Override
                    protected void beforeHookedMethod(MethodHookParam param) {
                        HookConfig config = getSystemConfig(classLoader);
                        if (!isRootXposed(config) || !config.allowDowngrade)
                            return;

                        Class<?> returnType = ((java.lang.reflect.Method) param.method)
                                .getReturnType();

                        if (returnType == boolean.class || returnType == Boolean.class)
                            param.setResult(true);
                        else
                            param.setResult(null);
                    }
                });
            }
        }
    }

    private HookConfig getSystemConfig(ClassLoader classLoader) {
        long now = SystemClock.elapsedRealtime();
        if (now - sLastSystemConfigReadRealtime < CONFIG_CACHE_MS)
            return sCachedSystemConfig;

        Context context = getSystemContext(classLoader);
        HookConfig config = context == null ? new HookConfig() : readConfig(context);

        sCachedSystemConfig = config;
        sLastSystemConfigReadRealtime = now;
        return config;
    }

    private Context getSystemContext(ClassLoader classLoader) {
        try {
            Class<?> activityThread = XposedHelpers.findClass(
                    "android.app.ActivityThread",
                    classLoader
            );
            Object thread = XposedHelpers.callStaticMethod(
                    activityThread,
                    "currentActivityThread"
            );
            if (thread == null)
                return null;

            Object context = XposedHelpers.callMethod(thread, "getSystemContext");
            return context instanceof Context ? (Context) context : null;
        } catch (Throwable t) {
            return null;
        }
    }

    private HookConfig readConfig(Context context) {
        HookConfig config = new HookConfig();
        Uri statusUri = Uri.parse(
                "content://" + BuildConfig.APPLICATION_ID + ".hookconfig/status"
        );

        try (Cursor cursor = context.getContentResolver().query(
                statusUri,
                new String[]{
                        "enabled",
                        "appMode",
                        "verbose",
                        "stockFallback",
                        "allowDowngrade"
                },
                null,
                null,
                null
        )) {
            if (cursor == null || !cursor.moveToFirst())
                return config;

            config.enabled = readBool(cursor, "enabled", false);
            config.appMode = readString(cursor, "appMode", VsiAppMode.NORMAL.value());
            config.verbose = readBool(cursor, "verbose", false);
            config.stockFallback = readBool(cursor, "stockFallback", true);
            config.allowDowngrade = readBool(cursor, "allowDowngrade", false);
            return config;
        } catch (Throwable t) {
            return config;
        }
    }

    private boolean isRootXposed(HookConfig config) {
        return VsiAppMode.ROOT_XPOSED.value().equals(config.appMode);
    }

    private boolean readBool(Cursor cursor, String column, boolean fallback) {
        int index = cursor.getColumnIndex(column);
        return index < 0 ? fallback : cursor.getInt(index) == 1;
    }

    private String readString(Cursor cursor, String column, String fallback) {
        int index = cursor.getColumnIndex(column);
        if (index < 0)
            return fallback;
        String value = cursor.getString(index);
        return value == null ? fallback : value;
    }

    private static class HookConfig {
        boolean enabled;
        String appMode = VsiAppMode.NORMAL.value();
        boolean verbose;
        boolean stockFallback = true;
        boolean allowDowngrade;
    }
}
