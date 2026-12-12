package com.aefyr.sai.xposed;

import android.app.Activity;
import android.app.Dialog;
import android.content.Context;
import android.content.ContextWrapper;
import android.content.ClipData;
import android.content.ComponentName;
import android.content.Intent;
import android.net.Uri;
import com.aefyr.sai.BuildConfig;
import android.content.res.ColorStateList;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.InsetDrawable;
import android.view.View;
import android.view.ViewGroup;
import android.view.Window;
import android.widget.Button;
import android.widget.TextView;

/** Runs in the installer's process, so only Android resources may be referenced here. */
final class SystemInstallerDialogStyle {
    private static final int SURFACE = 0xff161418;
    private static final int TEXT = 0xfff8f3fc;
    private static final int ACCENT = 0xffdab8ed;

    private SystemInstallerDialogStyle() {}

    static Activity installActivity(Dialog dialog) {
        Context context = dialog.getOwnerActivity();
        if (context == null)
            context = dialog.getContext();
        while (context instanceof ContextWrapper && !(context instanceof Activity)) {
            Context next = ((ContextWrapper) context).getBaseContext();
            if (next == context) return null;
            context = next;
        }
        if (!(context instanceof Activity)) return null;
        Activity host = (Activity) context;
        String name = host.getClass().getSimpleName();
        return name.equals("InstallLaunch") || name.equals("PackageInstallerActivity")
                || name.equals("InstallStart") ? host : null;
    }

    static boolean showVsiActions(Activity host, Dialog dialog) {
        Intent entry = host.getIntent();
        if (entry == null || host.isFinishing() || host.isDestroyed()
                || !(Intent.ACTION_VIEW.equals(entry.getAction()) || Intent.ACTION_INSTALL_PACKAGE.equals(entry.getAction()))
                || entry.getBooleanExtra(VsiSystemInstallerHook.EXTRA_BYPASS_SYSTEM_HOOK, false)) return false;
        Uri uri = entry.getData();
        if (uri == null || !isApkUri(uri, entry)) return false;
        TextView confirm = dialog.findViewById(android.R.id.button1);
        if (confirm == null || !isInstallButton(confirm)) return false;
        // Only hand off after the stock installer has validated the source and reached its
        // actual install prompt. Session confirmations have no external APK to hand off.
        Intent vsi = new Intent(Intent.ACTION_VIEW).setComponent(new ComponentName(
                BuildConfig.APPLICATION_ID, "com.aefyr.sai.ui.activities.ApkActionViewProxyActivity"));
        vsi.setDataAndType(uri, "application/vnd.android.package-archive");
        vsi.setClipData(ClipData.newRawUri("APK", uri));
        vsi.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_ACTIVITY_FORWARD_RESULT
                | (entry.getFlags() & Intent.FLAG_GRANT_WRITE_URI_PERMISSION));
        vsi.putExtra(VsiSystemInstallerHook.EXTRA_FROM_SYSTEM_HOOK, true);
        try {
            host.startActivity(vsi);
        } catch (RuntimeException unavailable) {
            android.util.Log.w("VSI-Installer", "Stock dialog retained", unavailable);
            return false;
        }
        // Cancelling the uncommitted stock preview releases its temporary session.
        // Finishing through the real lifecycle also preserves the forwarded caller result.
        dialog.cancel();
        if (!host.isFinishing()) host.finish();
        android.util.Log.i("VSI-Installer", "Opened VSI actions from the stock install dialog");
        return true;
    }

    private static boolean isApkUri(Uri uri, Intent intent) {
        if (!"content".equals(uri.getScheme()) && !"file".equals(uri.getScheme())) return false;
        if ("application/vnd.android.package-archive".equalsIgnoreCase(intent.getType())) return true;
        String name = uri.getLastPathSegment();
        return name != null && name.toLowerCase(java.util.Locale.ROOT).endsWith(".apk");
    }

    static void apply(Dialog dialog) {
        Window window = dialog.getWindow();
        if (window == null) return;
        View root = window.getDecorView();
        TextView positive = root.findViewById(android.R.id.button1);
        if (positive == null || !isInstallButton(positive)) return;
        float density = root.getResources().getDisplayMetrics().density;
        GradientDrawable surface = new GradientDrawable();
        surface.setColor(SURFACE);
        surface.setCornerRadius(24 * density);
        int inset = Math.round(8 * density);
        window.setBackgroundDrawable(new InsetDrawable(surface, inset));
        int panelId = root.getResources().getIdentifier("parentPanel", "id", "android");
        View panel = panelId == 0 ? null : root.findViewById(panelId);
        if (panel != null) {
            GradientDrawable panelSurface = new GradientDrawable();
            panelSurface.setColor(SURFACE);
            panelSurface.setCornerRadius(24 * density);
            panel.setBackground(panelSurface);
        }
        tintLabels(root);
        ColorStateList actionText = new ColorStateList(
                new int[][]{new int[]{-android.R.attr.state_enabled}, new int[]{}},
                new int[]{0xffa19aa5, ACCENT});
        positive.setTextColor(actionText);
        TextView cancel = root.findViewById(android.R.id.button2);
        if (cancel != null) cancel.setTextColor(actionText);
        android.util.Log.i("VSI-Installer", "Applied install dialog colors");
    }

    private static boolean isInstallButton(TextView button) {
        Context c = button.getContext();
        String label = button.getText().toString().trim();
        // Google distributes the installer under a different application ID from
        // the AOSP resource namespace, including on Samsung One UI.
        for (String namespace : new String[]{c.getPackageName(), "com.android.packageinstaller"}) {
            for (String resource : new String[]{"install", "update", "install_button", "update_button"}) {
                int id = c.getResources().getIdentifier(resource, "string", namespace);
                if (id != 0 && label.equalsIgnoreCase(c.getString(id))) return true;
            }
        }
        return false;
    }

    private static void tintLabels(View v) {
        if (v instanceof TextView && !(v instanceof Button) && !v.isClickable())
            ((TextView) v).setTextColor(TEXT);
        if (v instanceof ViewGroup) {
            ViewGroup group = (ViewGroup) v;
            for (int i = 0; i < group.getChildCount(); i++)
                tintLabels(group.getChildAt(i));
        }
    }
}
