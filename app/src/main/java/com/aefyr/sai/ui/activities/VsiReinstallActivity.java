package com.aefyr.sai.ui.activities;

import android.content.Context;
import android.content.Intent;
import android.net.Uri;

public class VsiReinstallActivity extends ApkActionViewProxyActivity {
    public static void open(Context context, Uri source) {
        Intent intent = new Intent(Intent.ACTION_VIEW)
                .setClass(context, VsiReinstallActivity.class)
                .setData(source);
        context.startActivity(intent);
    }

    @Override
    protected boolean shouldOpenFullInstaller(Intent intent) {
        return false;
    }
}
