package com.aefyr.sai.runner;

import android.app.Activity;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.ServiceConnection;
import android.content.res.Configuration;
import android.graphics.Color;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.Message;
import android.os.Messenger;
import android.os.ParcelFileDescriptor;
import android.os.RemoteException;
import android.text.Editable;
import android.text.InputFilter;
import android.text.InputType;
import android.text.TextWatcher;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewConfiguration;
import android.view.WindowManager;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputMethodManager;
import android.widget.Button;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.TextView;
import android.widget.Toast;

import com.aefyr.sai.R;
import com.aefyr.sai.utils.PreferencesHelper;
import com.aefyr.sai.utils.VsiLocaleHelper;
import java.io.File;
import java.io.IOException;
import java.util.UUID;

public final class RunnerActivity extends Activity {
    public static final String PREFERENCE = "vsi_run_apk", FILE = "file", LABEL = "label";
    private GuestScreen screen;
    private FrameLayout stage;
    private LinearLayout notice;
    private TextView status;
    private ProgressBar progress;
    private Button keyboard, retry;
    private EditText field;
    private int guestWidth = 720, guestHeight = 1440, request, editorId, inputX, inputY, inputW, inputH;
    private float downX, downY;
    private boolean ready, started, syncingText;
    private ParcelFileDescriptor apk;
    private Session session;
    private final Handler timer = new Handler(Looper.getMainLooper());
    private final Runnable timeout = () -> error(getString(R.string.vsi_run_timeout));

    @Override protected void attachBaseContext(Context base) { super.attachBaseContext(VsiLocaleHelper.wrap(base)); }

    @Override protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        if (!PreferencesHelper.getInstance(this).getPrefs().getBoolean(PREFERENCE, false)) { finish(); return; }
        getWindow().setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE
                | WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_HIDDEN);
        buildScreen();
        try {
            apk = (ParcelFileDescriptor) getLastNonConfigurationInstance();
            if (apk == null) apk = openStagedApk();
            connect();
        } catch (IOException failure) { error(getString(R.string.vsi_run_file_gone)); }
    }

    private ParcelFileDescriptor openStagedApk() throws IOException {
        String name = getIntent().getStringExtra(FILE);
        if (name == null || !name.matches("vsi-open-[A-Za-z0-9_-]+\\.apk")) throw new IOException();
        File cache = getCacheDir().getCanonicalFile();
        File staged = new File(cache, name).getCanonicalFile();
        if (!cache.equals(staged.getParentFile())) throw new IOException();
        ParcelFileDescriptor result = ParcelFileDescriptor.open(staged, ParcelFileDescriptor.MODE_READ_ONLY);
        // Keep only an open descriptor. Even a process kill then frees the
        // staging space. The caller's original content URI is never modified.
        if (!staged.delete()) { result.close(); throw new IOException(); }
        return result;
    }

    private void buildScreen() {
        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setBackgroundColor(Color.BLACK);
        root.setFocusableInTouchMode(true);
        LinearLayout bar = new LinearLayout(this);
        bar.setGravity(Gravity.CENTER_VERTICAL);
        bar.setBackgroundColor(0xff171419);
        bar.setPadding(dp(12), 0, dp(4), 0);
        TextView title = new TextView(this);
        title.setText(getIntent().getStringExtra(LABEL));
        title.setTextColor(Color.WHITE);
        title.setTextSize(17);
        title.setSingleLine(true);
        title.setEllipsize(android.text.TextUtils.TruncateAt.END);
        bar.addView(title, new LinearLayout.LayoutParams(0, -2, 1));
        keyboard = button(R.string.vsi_run_keyboard, v -> {
            if (editorId == 0) { ++request; input(7, -1, -1, 0, 0, ""); }
            else showKeyboard();
        });
        keyboard.setEnabled(false);
        bar.addView(keyboard);
        bar.addView(button(R.string.vsi_run_exit, v -> finish()));
        root.addView(bar, -1, -2);

        stage = new FrameLayout(this);
        screen = new GuestScreen(this);
        screen.setContentDescription(getIntent().getStringExtra(LABEL));
        screen.setOnTouchListener((v, event) -> touch(event));
        stage.addView(screen, new FrameLayout.LayoutParams(1, 1, Gravity.CENTER));
        stage.addOnLayoutChangeListener((v, l, t, r, b, pl, pt, pr, pb) -> {
            if (r-l != pr-pl || b-t != pb-pt) sizeScreen();
        });
        field = new EditText(this);
        if (Build.VERSION.SDK_INT >= 26) field.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO);
        field.setTextSize(16);
        field.setSingleLine(true);
        field.setTextColor(Color.WHITE);
        field.setBackgroundColor(0xff322b39);
        field.setPadding(dp(6), 0, dp(6), 0);
        field.setFilters(new InputFilter[] { new InputFilter.LengthFilter(32768) });
        field.setImeOptions(EditorInfo.IME_ACTION_DONE | EditorInfo.IME_FLAG_NO_EXTRACT_UI
                | EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING);
        field.setVisibility(View.GONE);
        field.addTextChangedListener(new TextWatcher() {
            @Override public void beforeTextChanged(CharSequence s, int start, int count, int after) { }
            @Override public void afterTextChanged(Editable s) { }
            @Override public void onTextChanged(CharSequence s, int start, int before, int count) {
                if (syncingText || editorId <= 0) return;
                int oldLength = s.length() - count + before;
                input(6, editorId, start, start + before, oldLength, s.subSequence(start, start + count).toString());
            }
        });
        field.setOnEditorActionListener((v, action, event) -> {
            if (action != EditorInfo.IME_ACTION_DONE &&
                    (event == null || event.getKeyCode() != KeyEvent.KEYCODE_ENTER)) return false;
            if (event != null && event.getAction() == KeyEvent.ACTION_DOWN) return true;
            if (editorId == -1) input(3, 0, 0, 0, 0, field.getText().toString());
            hideField();
            return true;
        });
        stage.addView(field);
        notice = new LinearLayout(this);
        notice.setOrientation(LinearLayout.VERTICAL);
        notice.setGravity(Gravity.CENTER);
        notice.setPadding(dp(16), dp(12), dp(16), dp(12));
        notice.setBackgroundColor(0xff171419);
        progress = new ProgressBar(this);
        progress.setIndeterminateTintList(android.content.res.ColorStateList.valueOf(0xffdab8ed));
        notice.addView(progress, dp(30), dp(30));
        status = new TextView(this);
        status.setTextColor(Color.WHITE);
        status.setGravity(Gravity.CENTER);
        status.setPadding(0, dp(8), 0, 0);
        notice.addView(status);
        retry = button(R.string.vsi_run_retry, v -> connect());
        notice.addView(retry);
        stage.addView(notice, new FrameLayout.LayoutParams(-1, -2, Gravity.CENTER));
        root.addView(stage, new LinearLayout.LayoutParams(-1, 0, 1));
        setContentView(root);
    }

    private void connect() {
        disconnect();
        ready = false;
        keyboard.setEnabled(false);
        screen.setVisibility(View.INVISIBLE);
        screen.reset();
        retry.setVisibility(View.GONE);
        progress.setVisibility(View.VISIBLE);
        status.setText(R.string.vsi_run_loading);
        notice.setVisibility(View.VISIBLE);
        Session next = new Session();
        session = next;
        Intent intent = new Intent(this, RunnerService.class);
        if (Build.VERSION.SDK_INT >= 29) {
            String name = "guest" + UUID.randomUUID().toString().replace("-", "");
            next.bound = bindIsolatedService(intent, BIND_AUTO_CREATE, name, getMainExecutor(), next);
        } else next.bound = bindService(intent, next, BIND_AUTO_CREATE);
        if (next.bound) timer.postDelayed(timeout, 60_000);
        else error(getString(R.string.vsi_run_disconnected));
    }

    private final class Session implements ServiceConnection {
        Messenger remote;
        boolean bound;
        final Messenger inbox = new Messenger(new Handler(Looper.getMainLooper(), message -> {
            Bundle data = message.getData();
            data.setClassLoader(RunnerActivity.class.getClassLoader());
            if (session != this || isFinishing() || isDestroyed()) {
                if (message.what == RunnerService.FRAME) discard(data);
                return true;
            }
            if (message.what == RunnerService.FRAME) {
                screen.receive(data, new GuestScreen.Frames() {
                    public void presented(int w, int h) {
                        if (session != Session.this || isFinishing() || isDestroyed()) return;
                        guestWidth = w; guestHeight = h;
                        sizeScreen();
                        screen.setVisibility(View.VISIBLE);
                        timer.removeCallbacks(timeout);
                        ready = true;
                        keyboard.setEnabled(true);
                        notice.setVisibility(View.GONE);
                        send(RunnerService.FRAME_READ, new Bundle());
                    }
                    public void failed() {
                        if (session == Session.this) error(getString(R.string.vsi_run_disconnected));
                    }
                });
            } else if (message.what == RunnerService.EDITOR && data.getInt("request") == request && started) {
                showField(data);
            } else if (message.what == RunnerService.ERROR) error(failureText(data.getString("message", "")));
            else if (message.what == RunnerService.CLOSED) finish();
            return true;
        }));
        @Override public void onServiceConnected(ComponentName name, IBinder binder) {
            if (session != this) return;
            remote = new Messenger(binder);
            Bundle open = new Bundle();
            open.putParcelable("file", apk);
            open.putInt("landscape", landscape());
            open.putBoolean("visible", started);
            open.putString("locale", getResources().getConfiguration().locale.toLanguageTag());
            send(RunnerService.OPEN, open);
        }
        @Override public void onServiceDisconnected(ComponentName name) {
            if (session == this && !isFinishing()) error(getString(R.string.vsi_run_disconnected));
        }
        @Override public void onBindingDied(ComponentName name) { onServiceDisconnected(name); }
        @Override public void onNullBinding(ComponentName name) { onServiceDisconnected(name); }
    }

    private static void discard(Bundle packet) {
        try {
            if (packet.containsKey("frame")) {
                ParcelFileDescriptor fd = packet.getParcelable("frame");
                if (fd != null) fd.close();
            } else if (Build.VERSION.SDK_INT >= 27 && packet.containsKey("memory")) {
                android.os.SharedMemory memory = packet.getParcelable("memory");
                if (memory != null) memory.close();
            }
        } catch (IOException ignored) { }
    }

    private void sizeScreen() {
        if (stage.getWidth() == 0 || stage.getHeight() == 0) return;
        float scale = Math.min(stage.getWidth() / (float) guestWidth, stage.getHeight() / (float) guestHeight);
        int w = Math.max(1, Math.round(guestWidth * scale)), h = Math.max(1, Math.round(guestHeight * scale));
        if (screen.getLayoutParams().width != w || screen.getLayoutParams().height != h)
            screen.setLayoutParams(new FrameLayout.LayoutParams(w, h, Gravity.CENTER));
        if (editorId == 0) return;
        int totalW = stage.getWidth(), totalH = stage.getHeight();
        int fieldW = editorId < 0 ? totalW : Math.min(totalW, Math.max(dp(72), Math.round(inputW * scale)));
        int fieldH = Math.min(totalH, Math.max(dp(40), Math.round(inputH * scale)));
        FrameLayout.LayoutParams p = new FrameLayout.LayoutParams(fieldW, fieldH, Gravity.LEFT | Gravity.TOP);
        p.leftMargin = editorId < 0 ? 0 : Math.max(0, Math.min(totalW-fieldW, (totalW-w)/2+Math.round(inputX*scale)));
        p.topMargin = editorId < 0 ? totalH-fieldH : Math.max(0, Math.min(totalH-fieldH, (totalH-h)/2+Math.round(inputY*scale)));
        field.setLayoutParams(p);
    }

    private void showField(Bundle data) {
        String info = data.getString("editor");
        if (info == null) {
            hideField();
            if (data.getBoolean("manual")) {
                if (data.getBoolean("custom")) {
                    editorId = -1;
                    inputH = 0;
                    presentField("", 0, 0, InputType.TYPE_CLASS_TEXT);
                } else Toast.makeText(this, R.string.vsi_run_choose_field, Toast.LENGTH_SHORT).show();
            }
            return;
        }
        int newline = info.indexOf('\n');
        if (newline < 0) return;
        String[] parts = info.substring(0, newline).split(",");
        String text = info.substring(newline + 1);
        editorId = Integer.parseInt(parts[0]);
        inputX = Integer.parseInt(parts[1]); inputY = Integer.parseInt(parts[2]);
        inputW = Integer.parseInt(parts[3]); inputH = Integer.parseInt(parts[4]);
        presentField(text, Integer.parseInt(parts[5]), Integer.parseInt(parts[6]),
                parts.length > 7 ? Integer.parseInt(parts[7]) : InputType.TYPE_CLASS_TEXT);
    }

    private void presentField(String text, int start, int end, int inputType) {
        syncingText = true;
        field.setInputType(inputType);
        field.setText(text);
        int length = field.length();
        field.setSelection(Math.max(0, Math.min(length, start)), Math.max(0, Math.min(length, end)));
        syncingText = false;
        field.setVisibility(View.VISIBLE);
        sizeScreen();
        field.requestFocus();
        showKeyboard();
    }

    private void showKeyboard() {
        field.post(() -> {
            if (editorId != 0 && started) ((InputMethodManager) getSystemService(INPUT_METHOD_SERVICE))
                    .showSoftInput(field, InputMethodManager.SHOW_IMPLICIT);
        });
    }

    private void hideField() {
        if (editorId == 0) return;
        editorId = 0;
        ((InputMethodManager) getSystemService(INPUT_METHOD_SERVICE)).hideSoftInputFromWindow(field.getWindowToken(), 0);
        field.clearFocus();
        field.setVisibility(View.GONE);
    }

    private boolean touch(MotionEvent event) {
        if (!ready || screen.getWidth() == 0 || screen.getHeight() == 0) return true;
        if (event.getActionMasked() == MotionEvent.ACTION_DOWN) { downX = event.getX(); downY = event.getY(); }
        if (event.getActionMasked() == MotionEvent.ACTION_UP) {
            float x = event.getX(), y = event.getY();
            int slop = ViewConfiguration.get(this).getScaledTouchSlop();
            boolean tap = Math.hypot(x - downX, y - downY) <= slop;
            int x0 = Math.round(downX * guestWidth / screen.getWidth()), y0 = Math.round(downY * guestHeight / screen.getHeight());
            int x1 = Math.round(x * guestWidth / screen.getWidth()), y1 = Math.round(y * guestHeight / screen.getHeight());
            ++request;
            hideField();
            input(tap ? 1 : 2, x0, y0, x1, y1, Long.toString(event.getEventTime() - event.getDownTime()));
            if (tap) screen.performClick();
        }
        return true;
    }

    @Override public void onBackPressed() {
        if (editorId != 0) { ++request; hideField(); }
        else if (ready) input(4, 0, 0, 0, 0, "BACK");
        else super.onBackPressed();
    }

    @Override public boolean onKeyUp(int keyCode, KeyEvent event) {
        if (ready && editorId == 0) {
            if (keyCode == KeyEvent.KEYCODE_DEL || keyCode == KeyEvent.KEYCODE_ENTER) {
                input(4, 0, 0, 0, 0, keyCode == KeyEvent.KEYCODE_DEL ? "DEL" : "ENTER"); return true;
            }
            int unicode = event.getUnicodeChar();
            if (unicode > 0 && !Character.isISOControl(unicode)) {
                input(3, 0, 0, 0, 0, new String(Character.toChars(unicode))); return true;
            }
        }
        return super.onKeyUp(keyCode, event);
    }

    private void input(int kind, int x, int y, int endX, int endY, String value) {
        if (!ready && kind != 5) return;
        Bundle data = new Bundle();
        data.putInt("request", request);
        data.putInt("kind", kind); data.putInt("x", x); data.putInt("y", y);
        data.putInt("endX", endX); data.putInt("endY", endY); data.putString("value", value);
        send(RunnerService.INPUT, data);
    }
    private void send(int what, Bundle data) {
        if (session == null || session.remote == null) return;
        Message message = Message.obtain(null, what);
        message.replyTo = session.inbox;
        message.setData(data);
        try { session.remote.send(message); }
        catch (RemoteException unavailable) { error(getString(R.string.vsi_run_disconnected)); }
    }

    private String failureText(String text) {
        if (text.startsWith("INFLATE")) {
            java.util.regex.Matcher tag = java.util.regex.Pattern.compile("<([\\w.$]+)>").matcher(text);
            return getString(R.string.vsi_run_missing_layout) + (tag.find() ? "\n" + tag.group(1) : "");
        }
        if (text.startsWith("NOT_IMPLEMENTED") || text.startsWith("UNSUPPORTED") || text.startsWith("NOT_FOUND")
                || text.contains("UnsatisfiedLinkError") || text.contains("NoClassDefFoundError")) {
            java.util.regex.Matcher api = java.util.regex.Pattern.compile("L[\\w/$]+;->[\\w$<>]+").matcher(text);
            return getString(R.string.vsi_run_missing_api)
                    + (api.find() ? "\n" + api.group().substring(1).replace(";->", ".").replace('/', '.') : "");
        }
        if (text.equals("No launcher activity.")) return getString(R.string.vsi_run_no_launcher);
        if (text.equals("No runnable DEX code.")) return getString(R.string.vsi_run_no_code);
        return text.isEmpty() ? getString(R.string.vsi_run_disconnected) : text;
    }

    private void error(String reason) {
        if (isFinishing() || isDestroyed()) return;
        disconnect();
        ready = false;
        ++request;
        hideField();
        screen.setVisibility(View.INVISIBLE);
        keyboard.setEnabled(false);
        progress.setVisibility(View.GONE);
        status.setText(getString(R.string.vsi_run_failed, reason));
        retry.setVisibility(apk == null ? View.GONE : View.VISIBLE);
        notice.setVisibility(View.VISIBLE);
    }

    private int landscape() {
        return getResources().getConfiguration().orientation == Configuration.ORIENTATION_LANDSCAPE ? 1 : 0;
    }
    @Override public void onConfigurationChanged(Configuration configuration) {
        super.onConfigurationChanged(configuration);
        ++request;
        hideField();
        input(5, landscape(), 0, 0, 0, "");
    }

    private void setGuestVisible(boolean visible) {
        started = visible;
        Bundle data = new Bundle();
        data.putBoolean("visible", visible);
        send(RunnerService.VISIBLE, data);
    }
    @Override protected void onStart() { super.onStart(); setGuestVisible(true); }
    @Override protected void onStop() { setGuestVisible(false); super.onStop(); }
    @Override public Object onRetainNonConfigurationInstance() { return apk; }
    @Override protected void onDestroy() {
        disconnect();
        if (screen != null) screen.close();
        if (apk != null && !isChangingConfigurations()) {
            try { apk.close(); } catch (IOException ignored) { }
        }
        super.onDestroy();
    }
    private void disconnect() {
        timer.removeCallbacks(timeout);
        Session previous = session;
        session = null;
        if (previous != null && previous.bound) unbindService(previous);
    }
    private Button button(int label, View.OnClickListener listener) {
        Button btn = new Button(this, null, android.R.attr.borderlessButtonStyle);
        btn.setText(label); btn.setTextColor(0xffdab8ed); btn.setAllCaps(false); btn.setOnClickListener(listener);
        return btn;
    }
    private int dp(int value) { return Math.round(value * getResources().getDisplayMetrics().density); }
}
