package com.aefyr.sai.installer2.impl.rootless;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageInstaller;

/** Receives only explicit callbacks from the PendingIntent passed to Android. */
public class InstallStatusReceiver extends BroadcastReceiver {
    @Override public void onReceive(Context context, Intent intent) {
        int id = intent.getIntExtra(PackageInstaller.EXTRA_SESSION_ID, -1);
        RootlessSaiPackageInstaller backend = RootlessSaiPackageInstaller.getInstance(context);
        if (!backend.ownsSession(id)) backend = XposedSaiPackageInstaller.getInstance(context);
        if (backend.ownsSession(id)) backend.receiveStatus(intent);
    }
}
