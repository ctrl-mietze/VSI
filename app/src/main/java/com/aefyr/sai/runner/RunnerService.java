package com.aefyr.sai.runner;

import android.app.Service;
import android.content.Intent;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.Message;
import android.os.Messenger;
import android.os.ParcelFileDescriptor;
import android.os.RemoteException;
import android.os.SystemClock;

import java.io.IOException;
import java.io.OutputStream;
import java.nio.ByteBuffer;
import java.util.concurrent.ScheduledThreadPoolExecutor;
import java.util.concurrent.TimeUnit;

public final class RunnerService extends Service {
    static final int OPEN = 1, VISIBLE = 2, INPUT = 3, FRAME = 4, ERROR = 5, CLOSED = 6;
    static final int FRAME_READ = 7, EDITOR = 8;
    private static native void openGuest(int descriptor, int landscape, String locale);
    private static native int step(int kind, int x, int y, int endX, int endY, String value);
    private static native byte[] frame();
    private static native long viewport();
    private static native void pixels(ByteBuffer memory);
    private static native int targetAt(int x, int y);
    private static native String editor(int target);
    private static native int hasCustomEditor();

    private final ScheduledThreadPoolExecutor worker = new ScheduledThreadPoolExecutor(1,
            task -> new Thread(null, task, "VSI guest", 12L * 1024 * 1024));
    private Messenger client;
    private boolean running, visible, dirty, awaitingFrame;
    private boolean shared = Build.VERSION.SDK_INT >= 27;
    private FrameTransport transport;
    private long clock;

    private final Messenger inbox = new Messenger(new Handler(Looper.getMainLooper(), message -> {
        int command = message.what;
        Messenger sender = message.replyTo;
        Bundle data = message.getData();
        data.setClassLoader(RunnerService.class.getClassLoader());
        worker.execute(() -> {
            try {
                if (command == OPEN) {
                    if (client != null && !client.equals(sender)) reply(CLOSED, new Bundle());
                    client = sender;
                    if (transport != null) { transport.close(); transport = null; }
                    awaitingFrame = false;
                    visible = data.getBoolean("visible", true);
                    try (ParcelFileDescriptor file = data.getParcelable("file")) {
                        if (file == null) throw new IllegalArgumentException("APK unavailable");
                        System.loadLibrary("vsi_runner");
                        openGuest(file.getFd(), data.getInt("landscape"), data.getString("locale", ""));
                    }
                    running = true;
                    clock = SystemClock.uptimeMillis();
                    dirty = true;
                    flushFrame();
                } else if (!sender.equals(client)) {
                    return;
                } else if (command == VISIBLE) {
                    visible = data.getBoolean("visible");
                    clock = SystemClock.uptimeMillis();
                    flushFrame();
                } else if (command == FRAME_READ) {
                    awaitingFrame = false;
                    flushFrame();
                } else if (command == INPUT && running) {
                    int kind = data.getInt("kind"), x = data.getInt("x"), y = data.getInt("y");
                    String value = data.getString("value", "");
                    // Hardware and IMEs can send a final delete as focus moves
                    // between windows. A screen with no editor has nothing to delete.
                    if (kind == 4 && "DEL".equals(value) && targetAt(-1, -1) == 0) return;
                    if (kind == 7) {
                        editorReply(data, targetAt(-1, -1));
                    } else {
                        int target = kind == 1 ? targetAt(x, y) : 0;
                        int change = step(kind, x, y, data.getInt("endX"), data.getInt("endY"), value);
                        if (change >= 0 && kind == 1) editorReply(data, target);
                        if (kind == 6 && change == 2) editorReply(data, 0);
                        changed(change);
                    }
                }
            } catch (Exception | LinkageError failure) { fail(failure); }
        });
        return true;
    }));

    @Override public void onCreate() {
        super.onCreate();
        worker.scheduleWithFixedDelay(() -> {
            if (!running || !visible) return;
            long now = SystemClock.uptimeMillis();
            int elapsed = (int) Math.min(500, now - clock);
            clock = now;
            try { changed(step(0, elapsed, 0, 0, 0, "")); }
            catch (Exception failure) { fail(failure); }
        }, 40, 40, TimeUnit.MILLISECONDS);
    }

    private void editorReply(Bundle input, int target) {
        Bundle response = new Bundle();
        response.putInt("request", input.getInt("request"));
        response.putBoolean("manual", input.getInt("kind") == 7);
        if (target == 0 && input.getInt("kind") == 7) response.putBoolean("custom", hasCustomEditor() != 0);
        if (target != 0) response.putString("editor", editor(target));
        reply(EDITOR, response);
    }

    private void changed(int change) throws IOException {
        if (change < 0) { running = false; reply(CLOSED, new Bundle()); }
        if (change > 0) { dirty = true; flushFrame(); }
    }

    private void flushFrame() throws IOException {
        if (!running || !visible || !dirty || awaitingFrame) return;
        dirty = false;
        if (shared) {
            long size = viewport();
            int width = (int) (size >>> 32), height = (int) size;
            long bytes = (long) width * height * 4;
            if (width <= 0 || height <= 0 || bytes > 32L * 1024 * 1024) throw new IOException("Invalid guest viewport");
            Bundle packet = new Bundle();
            if (transport == null || transport.pixels.capacity() != bytes) {
                if (transport != null) { transport.close(); transport = null; }
                try { transport = FrameTransport.writer((int) bytes); }
                catch (android.system.ErrnoException | IOException | SecurityException unavailable) { shared = false; }
                if (transport != null) packet.putParcelable("memory", transport.memory);
            }
            if (transport != null) {
                pixels(transport.pixels);
                packet.putInt("width", width);
                packet.putInt("height", height);
                awaitingFrame = reply(FRAME, packet);
                return;
            }
        }
        byte[] png = frame();
        ParcelFileDescriptor[] ends = ParcelFileDescriptor.createPipe();
        try (OutputStream output = new ParcelFileDescriptor.AutoCloseOutputStream(ends[1])) {
            try (ParcelFileDescriptor read = ends[0]) {
                Bundle data = new Bundle();
                data.putParcelable("frame", read);
                if (!reply(FRAME, data)) return;
                awaitingFrame = true;
            }
            output.write(png);
        }
    }

    private void fail(Throwable problem) {
        running = false;
        Bundle details = new Bundle();
        String text = problem.getMessage();
        details.putString("message", text == null ? problem.getClass().getSimpleName() : text.substring(0, Math.min(700, text.length())));
        reply(ERROR, details);
    }

    private boolean reply(int what, Bundle data) {
        if (client == null) return false;
        Message m = Message.obtain(null, what);
        m.setData(data);
        try { client.send(m); return true; }
        catch (RemoteException disconnected) { running = false; return false; }
    }

    @Override public IBinder onBind(Intent intent) { return inbox.getBinder(); }

    @Override public void onDestroy() {
        worker.shutdownNow();
        super.onDestroy();
        // Only this disposable, OS-isolated process owns the guest.
        android.os.Process.killProcess(android.os.Process.myPid());
    }
}
