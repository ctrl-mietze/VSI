package com.aefyr.sai.runner;

import android.content.Context;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.graphics.Rect;
import android.os.Bundle;
import android.os.ParcelFileDescriptor;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import java.io.IOException;
import java.io.InputStream;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/** Copies and presents guest pixels on one thread. Surface rotation and IME
 * resizing can redraw the last bitmap without ticking or restarting the VM. */
final class GuestScreen extends SurfaceView implements SurfaceHolder.Callback {
    interface Frames {
        void presented(int width, int height);
        void failed();
    }

    private final ExecutorService worker = Executors.newSingleThreadExecutor();
    private final Paint scaling = new Paint(Paint.FILTER_BITMAP_FLAG);
    private final Rect destination = new Rect();
    private FrameTransport source;
    private Bitmap last;

    GuestScreen(Context context) {
        super(context);
        getHolder().addCallback(this);
    }

    void receive(Bundle packet, Frames listener) {
        worker.execute(() -> {
            try {
                if (packet.containsKey("frame")) {
                    ParcelFileDescriptor fd = packet.getParcelable("frame");
                    if (fd == null) throw new IOException("Missing image");
                    try (InputStream input = new ParcelFileDescriptor.AutoCloseInputStream(fd)) {
                        Bitmap decoded = BitmapFactory.decodeStream(input);
                        if (decoded == null) throw new IOException("Missing image");
                        replace(decoded);
                    }
                } else {
                    if (packet.containsKey("memory")) {
                        if (source != null) { source.close(); source = null; }
                        source = FrameTransport.reader(packet);
                    }
                    int w = packet.getInt("width"), h = packet.getInt("height");
                    long bytes = (long) w * h * 4;
                    if (source == null || w <= 0 || h <= 0 || bytes <= 0 || bytes != source.pixels.capacity())
                        throw new IOException("Invalid frame dimensions");
                    if (last == null || last.getWidth() != w || last.getHeight() != h || !last.isMutable())
                        replace(Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888));
                    source.pixels.rewind();
                    last.copyPixelsFromBuffer(source.pixels);
                }
                drawLast();
                int w = last.getWidth(), h = last.getHeight();
                main.post(() -> listener.presented(w, h));
            } catch (Exception failure) {
                main.post(listener::failed);
            }
        });
    }

    private final android.os.Handler main = new android.os.Handler(android.os.Looper.getMainLooper());

    private void replace(Bitmap bitmap) {
        if (last != null) last.recycle();
        last = bitmap;
    }

    private void drawLast() {
        if (last == null || !getHolder().getSurface().isValid()) return;
        Canvas canvas = null;
        try {
            canvas = getHolder().lockCanvas();
            if (canvas == null) return;
            destination.set(0, 0, canvas.getWidth(), canvas.getHeight());
            canvas.drawColor(Color.BLACK);
            canvas.drawBitmap(last, null, destination, scaling);
        } catch (IllegalArgumentException | IllegalStateException detached) {
            // The replacement surface replays last in surfaceChanged.
        } finally {
            if (canvas != null) {
                try { getHolder().unlockCanvasAndPost(canvas); }
                catch (IllegalArgumentException | IllegalStateException detached) { }
            }
        }
    }

    @Override public void surfaceCreated(SurfaceHolder holder) { }
    @Override public void surfaceChanged(SurfaceHolder holder, int format, int width, int height) {
        if (!worker.isShutdown()) worker.execute(this::drawLast);
    }
    @Override public void surfaceDestroyed(SurfaceHolder holder) { }

    void reset() {
        worker.execute(() -> {
            if (source != null) { source.close(); source = null; }
            replace(null);
        });
    }

    void close() {
        getHolder().removeCallback(this);
        reset();
        worker.shutdown();
    }
}
