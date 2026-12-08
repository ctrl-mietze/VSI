package com.aefyr.sai.ui.activities;

import android.content.ActivityNotFoundException;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ApplicationInfo;
import android.content.pm.PackageManager;
import android.content.pm.ResolveInfo;
import android.content.res.ColorStateList;
import android.graphics.Typeface;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.RippleDrawable;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.provider.Settings;
import android.view.Gravity;
import android.view.View;
import android.view.WindowManager;
import android.widget.Button;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;
import android.widget.Toast;

import androidx.annotation.NonNull;
import androidx.annotation.Nullable;
import androidx.appcompat.app.AppCompatActivity;
import androidx.lifecycle.ViewModelProvider;

import com.aefyr.sai.R;
import com.aefyr.sai.backup2.impl.local.LocalBackupStorageProvider;
import com.aefyr.sai.utils.VsiDeveloperOptions;
import com.aefyr.sai.runner.RunnerActivity;
import com.aefyr.sai.utils.PreferencesHelper;
import com.aefyr.sai.utils.VsiLocaleHelper;
import com.aefyr.sai.utils.VsiPackagePreflight;
import com.aefyr.sai.viewmodels.ExternalInstallViewModel;
import com.aefyr.sai.viewmodels.ExternalInstallViewModel.Action;
import com.aefyr.sai.viewmodels.ExternalInstallViewModel.Phase;

public class ApkActionViewProxyActivity extends AppCompatActivity {
    private static final int PICK_BACKUP_DIR = 41;
    private static final int RUN_APK = 42;
    private static final int UNINSTALL_FOR_REINSTALL = 43;
    private static final int TEXT = 0xfff8f3fc, MUTED = 0xffc7bdcd, ACCENT = 0xffdab8ed;
    private static final int SURFACE = 0xff151416, ROW = 0xff252127, INK = 0xff301d3e;
    private ExternalInstallViewModel model;
    private LinearLayout content;

    public static ComponentName getComponentName(Context context) {
        return new ComponentName(context, ApkActionViewProxyActivity.class);
    }

    @Override protected void attachBaseContext(Context base) {
        super.attachBaseContext(VsiLocaleHelper.wrap(base));
    }

    @Override protected void onCreate(@Nullable Bundle state) {
        super.onCreate(state);
        Intent intent = getIntent();
        if (intent.getData() == null || !(Intent.ACTION_VIEW.equals(intent.getAction())
                || Intent.ACTION_INSTALL_PACKAGE.equals(intent.getAction()))) {
            finish();
            return;
        }

        if (shouldOpenFullInstaller(intent)) {
            Intent full = new Intent(Intent.ACTION_VIEW).setClass(this, MainActivity.class)
                    .setDataAndType(intent.getData(), intent.getType())
                    .addFlags(intent.getFlags() & (Intent.FLAG_GRANT_READ_URI_PERMISSION
                            | Intent.FLAG_GRANT_WRITE_URI_PERMISSION | Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION));
            full.setClipData(android.content.ClipData.newRawUri("APK", intent.getData()));
            startActivity(full);
            finish();
            return;
        }

        ScrollView scroll = new ScrollView(this);
        scroll.setBackground(shape(SURFACE, 26));
        scroll.setClipToOutline(true);
        content = new LinearLayout(this);
        content.setOrientation(LinearLayout.VERTICAL);
        content.setPadding(dp(20), dp(22), dp(20), dp(10));
        scroll.addView(content);
        setContentView(scroll);
        int width = Math.min(dp(448), getResources().getDisplayMetrics().widthPixels - dp(32));
        getWindow().setLayout(width, WindowManager.LayoutParams.WRAP_CONTENT);
        model = new ViewModelProvider(this).get(ExternalInstallViewModel.class);
        model.phase.observe(this, this::render);
        model.open(intent.getData(), state != null && state.getBoolean("submitted"));
    }

    protected boolean shouldOpenFullInstaller(Intent intent) {
        return !VsiDeveloperOptions.getInstance(this).quickInstallSheet()
                && !intent.getBooleanExtra(com.aefyr.sai.xposed.VsiSystemInstallerHook.EXTRA_FROM_SYSTEM_HOOK, false);
    }

    private void render(Phase phase) {
        content.removeAllViews();
        setFinishOnTouchOutside(!model.busy());
        if (phase == Phase.DONE) {
            Toast.makeText(this, model.message, Toast.LENGTH_LONG).show();
            setResult(RESULT_OK, new Intent().putExtra("android.intent.extra.INSTALL_RESULT", 1));
            finish();
            return;
        }
        VsiPackagePreflight.Result info = model.apk == null ? null : model.apk.info;
        LinearLayout header = new LinearLayout(this);
        header.setGravity(Gravity.CENTER_VERTICAL);
        ImageView icon = new ImageView(this);
        if (info != null && info.icon != null) icon.setImageDrawable(info.icon);
        else icon.setImageResource(R.drawable.vsi_launcher_icon);
        header.addView(icon, dp(46), dp(46));
        LinearLayout titles = new LinearLayout(this);
        titles.setPadding(dp(14), 0, 0, 0);
        titles.setOrientation(LinearLayout.VERTICAL);
        titles.addView(label(info == null ? getString(R.string.app_name) : info.appName, 22, TEXT, true));
        if (info != null) {
            String version = info.versionName == null ? String.valueOf(info.versionCode) : info.versionName;
            if (info.installed && info.installedVersionName != null && info.installedVersionCode != info.versionCode)
                version = info.installedVersionName + " → " + version;
            titles.addView(label(info.packageName + " · " + version, 13, MUTED, false));
        }
        header.addView(titles, new LinearLayout.LayoutParams(0, -2, 1));
        content.addView(header);
        if (phase == Phase.CHOOSE) {
            boolean mismatch = info.installed && !info.signatureMatch;
            boolean blocked = mismatch && VsiDeveloperOptions.getInstance(this).signatureGuard();
            if (mismatch) addMessage(getString(R.string.vsi_quick_signature_warning));
            row(Action.INSTALL, R.string.vsi_external_install, R.drawable.ic_install_full, blocked);
            row(Action.SYSTEM, R.string.vsi_external_system, R.drawable.ic_root, blocked);
            row(Action.DELETE, R.string.vsi_external_delete, R.drawable.ic_delete, blocked);
            row(Action.BACKUP, R.string.vsi_external_backup, R.drawable.ic_backup_enqueue, blocked);
            if (model.canReinstall())
                row(Action.REINSTALL, R.string.vsi_external_reinstall, R.drawable.ic_install_full, false);
            if (PreferencesHelper.getInstance(this).getPrefs().getBoolean(RunnerActivity.PREFERENCE, false))
                row(Action.RUN, R.string.vsi_run_action, R.drawable.ic_vsi_play, false);
        } else {
            addMessage(phase == Phase.ERROR ? model.message : getString(
                    phase == Phase.READING ? R.string.vsi_quick_analyzing :
                    phase == Phase.UNINSTALLING ? R.string.vsi_external_reinstall_waiting :
                    phase == Phase.INSTALLING ? R.string.vsi_external_installing : R.string.vsi_external_followup));
        }
        if (!model.busy()) {
            Button close = new Button(this, null, android.R.attr.borderlessButtonStyle);
            close.setText(phase == Phase.ERROR ? android.R.string.ok : android.R.string.cancel);
            close.setTextColor(ACCENT);
            close.setAllCaps(false);
            close.setOnClickListener(v -> finish());
            LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(-2, dp(48));
            lp.gravity = Gravity.END;
            lp.topMargin = dp(6);
            content.addView(close, lp);
        }
    }

    private void row(Action action, int title, int icon, boolean blocked) {
        boolean primary = action == Action.INSTALL;
        int unavailable = model.unavailable(action);
        boolean enabled = !blocked && unavailable == 0;
        int foreground = primary && enabled ? INK : enabled ? TEXT : MUTED;
        Button button = new Button(this);
        button.setGravity(Gravity.CENTER_VERTICAL | Gravity.START);
        button.setTextSize(15);
        button.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        button.setTextColor(foreground);
        button.setAllCaps(false);
        button.setText(getString(title));
        button.setMinHeight(dp(52));
        button.setPadding(dp(16), dp(8), dp(14), dp(8));
        Drawable mark = getResources().getDrawable(icon, getTheme()).mutate();
        mark.setBounds(0, 0, dp(23), dp(23));
        mark.setTint(primary && enabled ? INK : ACCENT);
        button.setCompoundDrawablesRelative(mark, null, null, null);
        button.setCompoundDrawablePadding(dp(14));
        button.setStateListAnimator(null);
        button.setBackgroundTintList(null);
        button.setBackground(new RippleDrawable(ColorStateList.valueOf(0x387e6191),
                shape(primary && enabled ? ACCENT : ROW, 17), null));
        button.setFilterTouchesWhenObscured(true);
        button.setEnabled(enabled);
        if (!enabled) button.setAlpha(.60f);
        button.setOnClickListener(v -> choose(action));
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(-1, -2);
        lp.topMargin = dp(primary ? 18 : 7);
        content.addView(button, lp);
        int hint = unavailable;
        if (hint == 0 && action == Action.SYSTEM) hint = R.string.vsi_external_system_hint;
        if (hint == 0 && action == Action.BACKUP && !model.hasBackupFolder()) hint = R.string.vsi_external_backup_folder;
        if (action == Action.REINSTALL) hint = R.string.vsi_external_reinstall_hint;
        if (hint != 0) {
            TextView detail = label(getString(hint), 12, MUTED, false);
            detail.setPaddingRelative(dp(15), dp(3), dp(5), 0);
            content.addView(detail);
        }
    }

    private void choose(Action action) {
        if (action == Action.REINSTALL) {
            openAndroidUninstaller();
            return;
        }
        if (action == Action.RUN) {
            Intent run = new Intent(this, RunnerActivity.class)
                    .putExtra(RunnerActivity.FILE, model.apk.file.getName())
                    .putExtra(RunnerActivity.LABEL, model.apk.info.appName);
            startActivityForResult(run, RUN_APK);
            return;
        }
        if (action == Action.BACKUP && !model.hasBackupFolder()) {
            startActivityForResult(new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE)
                    .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_GRANT_WRITE_URI_PERMISSION
                            | Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION), PICK_BACKUP_DIR);
            return;
        }
        model.install(action, getIntent().getData());
    }

    private void openAndroidUninstaller() {
        PackageManager pm = getPackageManager();
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O && !pm.canRequestPackageInstalls()) {
            Toast.makeText(this, R.string.vsi_external_reinstall_allow_installs, Toast.LENGTH_LONG).show();
            try {
                startActivity(new Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                        Uri.fromParts("package", getPackageName(), null)));
            } catch (ActivityNotFoundException | SecurityException ignored) {
                // The user can reach the same permission in Android settings.
            }
            return;
        }
        if (!model.beginUninstall()) return;
        Intent uninstall = new Intent(Intent.ACTION_DELETE, Uri.fromParts("package", model.apk.info.packageName, null))
                .putExtra(Intent.EXTRA_RETURN_RESULT, true);
        for (ResolveInfo handler : pm.queryIntentActivities(uninstall, PackageManager.MATCH_DEFAULT_ONLY)) {
            int systemFlags = ApplicationInfo.FLAG_SYSTEM | ApplicationInfo.FLAG_UPDATED_SYSTEM_APP;
            if ((handler.activityInfo.applicationInfo.flags & systemFlags) == 0) continue;
            uninstall.setClassName(handler.activityInfo.packageName, handler.activityInfo.name);
            try {
                startActivityForResult(uninstall, UNINSTALL_FOR_REINSTALL);
                return;
            } catch (ActivityNotFoundException | SecurityException ignored) {
                // Try another system handler when the first is inaccessible.
            }
        }
        model.onUninstallFailed();
    }

    @Override protected void onActivityResult(int request, int result, @Nullable Intent data) {
        super.onActivityResult(request, result, data);
        if (request == UNINSTALL_FOR_REINSTALL) {
            if (result == RESULT_OK || result == RESULT_CANCELED)
                model.onUninstallFinished(result == RESULT_OK, getIntent().getData());
            else model.onUninstallFailed();
            return;
        }
        if (request == RUN_APK) { finish(); return; }
        if (request != PICK_BACKUP_DIR || result != RESULT_OK || data == null || data.getData() == null) return;
        try {
            Uri tree = data.getData();
            int flags = data.getFlags() & (Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_GRANT_WRITE_URI_PERMISSION);
            if ((flags & Intent.FLAG_GRANT_WRITE_URI_PERMISSION) == 0) throw new SecurityException();
            getContentResolver().takePersistableUriPermission(tree, flags);
            LocalBackupStorageProvider.getInstance(this).setBackupDirUri(tree);
            model.install(Action.BACKUP, getIntent().getData());
        } catch (RuntimeException e) {
            Toast.makeText(this, R.string.vsi_external_no_backup, Toast.LENGTH_LONG).show();
        }
    }

    private void addMessage(String value) {
        TextView status = label(value, 15, MUTED, false);
        status.setPadding(0, dp(17), 0, dp(6));
        status.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        content.addView(status);
    }

    private TextView label(String value, int size, int color, boolean bold) {
        TextView v = new TextView(this);
        v.setText(value);
        v.setTextSize(size);
        v.setTextColor(color);
        if (bold) v.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        return v;
    }

    private GradientDrawable shape(int color, int radius) {
        GradientDrawable bg = new GradientDrawable();
        bg.setColor(color);
        bg.setCornerRadius(dp(radius));
        return bg;
    }

    private int dp(int value) { return Math.round(value * getResources().getDisplayMetrics().density); }

    @Override public void onBackPressed() {
        if (!model.busy()) super.onBackPressed();
    }

    @Override protected void onSaveInstanceState(@NonNull Bundle out) {
        super.onSaveInstanceState(out);
        out.putBoolean("submitted", model.busy());
    }
}
