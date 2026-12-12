package com.aefyr.sai.viewmodels;

import android.app.Application;
import android.content.Context;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;

import androidx.annotation.NonNull;
import androidx.lifecycle.AndroidViewModel;
import androidx.lifecycle.MutableLiveData;

import com.aefyr.sai.R;
import com.aefyr.sai.backup2.BackupStorage;
import com.aefyr.sai.backup2.backuptask.config.SingleBackupTaskConfig;
import com.aefyr.sai.backup2.impl.BackupService2;
import com.aefyr.sai.backup2.impl.DefaultBackupManager;
import com.aefyr.sai.backup2.impl.local.LocalBackupStorageProvider;
import com.aefyr.sai.installer.ApkSourceBuilder;
import com.aefyr.sai.installer2.base.SaiPiSessionObserver;
import com.aefyr.sai.installer2.base.model.SaiPiSessionParams;
import com.aefyr.sai.installer2.base.model.SaiPiSessionState;
import com.aefyr.sai.installer2.base.model.SaiPiSessionStatus;
import com.aefyr.sai.installer2.impl.FlexSaiPackageInstaller;
import com.aefyr.sai.model.common.PackageMeta;
import com.aefyr.sai.utils.PreferencesHelper;
import com.aefyr.sai.utils.PreferencesValues;
import com.aefyr.sai.utils.VsiDeveloperOptions;
import com.aefyr.sai.utils.VsiExternalApk;
import com.aefyr.sai.utils.VsiInstallPolicy;
import com.aefyr.sai.utils.VsiLocaleHelper;
import com.aefyr.sai.utils.VsiModeManager;
import com.aefyr.sai.utils.VsiSystemAppModule;

import java.io.IOException;
import java.util.Collections;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

public class ExternalInstallViewModel extends AndroidViewModel implements SaiPiSessionObserver {
    public enum Action { INSTALL, SYSTEM, DELETE, BACKUP, RUN, REINSTALL }
    public enum Phase { READING, CHOOSE, UNINSTALLING, INSTALLING, FINISHING, DONE, ERROR }

    public final MutableLiveData<Phase> phase = new MutableLiveData<>();
    public VsiExternalApk apk;
    public String message;
    private final Context context;
    private final Handler main = new Handler(Looper.getMainLooper());
    private final ExecutorService worker = Executors.newSingleThreadExecutor();
    private Action selected;
    private String session;
    private String moduleManager;
    private boolean cleared;
    private boolean verifiedForReinstall;
    private FlexSaiPackageInstaller installer;

    public ExternalInstallViewModel(@NonNull Application app) {
        super(app);
        context = VsiLocaleHelper.wrap(app);
    }

    public void open(Uri source, boolean wasRunning) {
        if (phase.getValue() != null) return;
        if (wasRunning) {
            finishWith(context.getString(R.string.vsi_external_interrupted), false);
            return;
        }
        phase.setValue(Phase.READING);
        worker.execute(() -> {
            try {
                VsiExternalApk item = VsiExternalApk.open(context, source);
                boolean validForReinstall = item.isReinstallCandidate(context);
                main.post(() -> {
                    if (cleared) { item.file.delete(); return; }
                    apk = item;
                    verifiedForReinstall = validForReinstall;
                    phase.setValue(Phase.CHOOSE);
                });
            } catch (Exception e) {
                main.post(() -> finishWith(errorText(e), false));
            }
        });
    }

    public int unavailable(Action action) {
        PreferencesHelper prefs = PreferencesHelper.getInstance(context);
        if (action == Action.DELETE && VsiDeveloperOptions.getInstance(context).neverDeleteSource())
            return R.string.vsi_external_delete_locked;
        if ((action == Action.SYSTEM || action == Action.BACKUP) && prefs.getTargetUserId() >= 0
                && prefs.getTargetUserId() != android.os.Process.myUid() / 100000)
            return R.string.vsi_external_other_user;
        if (action == Action.SYSTEM) {
            if (apk.info.installedSystemApp) return R.string.vsi_external_system_existing;
            if (!VsiModeManager.getMode(context).hasRoot()) return R.string.vsi_external_system_unavailable;
        }
        return 0;
    }

    public boolean hasBackupFolder() {
        return LocalBackupStorageProvider.getInstance(context).isSetup();
    }

    public boolean busy() {
        return phase.getValue() == Phase.UNINSTALLING || phase.getValue() == Phase.INSTALLING
                || phase.getValue() == Phase.FINISHING;
    }

    public void install(Action action, Uri source) {
        if (action == Action.RUN || action == Action.REINSTALL
                || phase.getValue() != Phase.CHOOSE || unavailable(action) != 0) return;
        selected = action;
        phase.setValue(Phase.INSTALLING);
        worker.execute(() -> {
            try {
                if (action == Action.SYSTEM) moduleManager = VsiSystemAppModule.manager(context);
                main.post(() -> enqueue(source));
            } catch (Exception e) {
                main.post(() -> finishWith(errorText(e), false));
            }
        });
    }

    public boolean canReinstall() {
        return verifiedForReinstall && VsiExternalApk.targetsCurrentUser(context);
    }

    public boolean beginUninstall() {
        if (phase.getValue() != Phase.CHOOSE || !canReinstall()) return false;
        try {
            PackageInfo installed = context.getPackageManager().getPackageInfo(apk.info.packageName, 0);
            if (installed.lastUpdateTime == apk.info.installedLastUpdateTime && apk.file.isFile()) {
                phase.setValue(Phase.UNINSTALLING);
                return true;
            }
        } catch (PackageManager.NameNotFoundException ignored) {
            // The installed app changed since the user opened the APK.
        }
        finishWith(context.getString(R.string.vsi_external_reinstall_changed), false);
        return false;
    }

    public void onUninstallFinished(boolean confirmed, Uri source) {
        if (phase.getValue() != Phase.UNINSTALLING) return;
        if (!confirmed) {
            phase.setValue(Phase.CHOOSE);
            return;
        }
        try {
            context.getPackageManager().getPackageInfo(apk.info.packageName, 0);
        } catch (PackageManager.NameNotFoundException removed) {
            selected = Action.REINSTALL;
            phase.setValue(Phase.INSTALLING);
            enqueue(source);
            return;
        }
        onUninstallFailed();
    }

    public void onUninstallFailed() {
        if (phase.getValue() == Phase.UNINSTALLING)
            finishWith(context.getString(R.string.vsi_external_reinstall_uninstall_failed), false);
    }

    private void enqueue(Uri source) {
        try {
            installer = FlexSaiPackageInstaller.getInstance(context);
            SaiPiSessionParams params = new SaiPiSessionParams(new ApkSourceBuilder(context)
                    .fromApkFiles(Collections.singletonList(apk.file)).build());
            boolean reinstall = selected == Action.REINSTALL;
            if (!reinstall) VsiInstallPolicy.apply(context, params);
            params.setSourceUris(Collections.singletonList(source))
                    .setExpectedPackageName(apk.info.packageName)
                    .setDeleteSourceAfterSuccess(false);
            installer.registerSessionObserver(this);
            int backend = reinstall ? PreferencesValues.INSTALLER_ROOTLESS
                    : PreferencesHelper.getInstance(context).getInstaller();
            session = installer.createSessionOnInstaller(backend, params);
            installer.enqueueSession(session);
        } catch (Exception e) {
            if (installer != null && session != null) installer.discardSession(session);
            finishWith(errorText(e), false);
        }
    }

    @Override public void onSessionStateChanged(SaiPiSessionState state) {
        if (!state.sessionId().equals(session)) return;
        if (state.status() == SaiPiSessionStatus.INSTALLATION_FAILED) {
            finishWith(state.shortError(), false);
            return;
        }
        if (state.status() != SaiPiSessionStatus.INSTALLATION_SUCCEED) return;
        session = null;
        installer.unregisterSessionObserver(this);
        if (!apk.info.packageName.equals(state.packageName())) {
            finishWith(context.getString(R.string.vsi_external_wrong_package), false);
            return;
        }
        phase.setValue(Phase.FINISHING);
        worker.execute(() -> {
            try {
                int result = R.string.vsi_external_installed;
                switch (selected) {
                    case DELETE:
                        apk.deleteOriginal(context);
                        result = R.string.vsi_external_deleted;
                        break;
                    case BACKUP:
                        checkedPackage();
                        startBackup();
                        return;
                    case SYSTEM:
                        VsiSystemAppModule.stage(context, checkedPackage().applicationInfo, moduleManager);
                        result = R.string.vsi_external_system_ready;
                        break;
                    default: break;
                }
                String msg = context.getString(result);
                main.post(() -> finishWith(msg, true));
            } catch (Exception e) {
                main.post(() -> partialFailure(e));
            }
        });
    }

    private PackageInfo checkedPackage() throws Exception {
        PackageInfo installed = context.getPackageManager().getPackageInfo(apk.info.packageName, 0);
        long version = Build.VERSION.SDK_INT >= 28 ? installed.getLongVersionCode() : installed.versionCode;
        if (version != apk.info.versionCode || installed.applicationInfo == null)
            throw new IOException(context.getString(R.string.vsi_external_wrong_package));
        return installed;
    }

    private void startBackup() throws Exception {
        DefaultBackupManager manager = DefaultBackupManager.getInstance(context);
        BackupStorage storage = manager.getDefaultBackupStorageProvider().getStorage();
        PackageMeta meta = PackageMeta.forPackage(context, apk.info.packageName);
        if (meta == null || !hasBackupFolder())
            throw new IOException(context.getString(R.string.vsi_external_no_backup));
        String token = storage.createBackupTask(new SingleBackupTaskConfig.Builder(storage.getStorageId(), meta)
                .setExportMode(!meta.hasSplits).build());
        BackupStorage.BackupProgressListener listener = new BackupStorage.BackupProgressListener() {
            @Override public void onBackupTaskStatusChanged(String id, BackupStorage.BackupTaskStatus status) {
                if (!token.equals(status.token())) return;
                switch (status.state()) {
                    case SUCCEEDED:
                        storage.removeBackupProgressListener(this);
                        finishWith(context.getString(R.string.vsi_external_backed_up), true);
                        break;
                    case CANCELLED:
                    case FAILED:
                        storage.removeBackupProgressListener(this);
                        partialFailure(status.exception() == null
                                ? new IOException(context.getString(R.string.vsi_external_no_backup)) : status.exception());
                        break;
                    default: break;
                }
            }
            @Override public void onBatchBackupTaskStatusChanged(String id, BackupStorage.BatchBackupTaskStatus status) {}
        };
        storage.addBackupProgressListener(listener, main);
        try {
            BackupService2.enqueueBackup(context, storage.getStorageId(), token);
        } catch (RuntimeException e) {
            storage.removeBackupProgressListener(listener);
            storage.cancelBackupTask(token);
            throw e;
        }
    }

    private String errorText(Exception e) {
        String text = e.getLocalizedMessage();
        return text == null ? e.getClass().getSimpleName() : text;
    }

    private void partialFailure(Exception e) {
        finishWith(context.getString(R.string.vsi_external_partial, errorText(e)), false);
    }

    private void finishWith(String text, boolean success) {
        session = null;
        if (installer != null) installer.unregisterSessionObserver(this);
        if (apk != null) apk.file.delete();
        message = text;
        phase.setValue(success ? Phase.DONE : Phase.ERROR);
        worker.shutdown();
    }

    @Override protected void onCleared() {
        cleared = true;
        if (busy() && phase.getValue() != Phase.UNINSTALLING) return;
        if (apk != null) apk.file.delete();
        worker.shutdown();
    }
}
