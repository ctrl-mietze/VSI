package com.aefyr.sai.runner;

import android.annotation.TargetApi;
import android.os.Bundle;
import android.os.SharedMemory;
import android.system.ErrnoException;
import android.system.OsConstants;
import java.io.IOException;
import java.nio.ByteBuffer;

/** One reusable pixel buffer, writable only in the isolated guest process. */
@TargetApi(27)
final class FrameTransport implements AutoCloseable {
    final SharedMemory memory;
    final ByteBuffer pixels;

    private FrameTransport(SharedMemory memory, ByteBuffer pixels) {
        this.memory = memory;
        this.pixels = pixels;
    }

    static FrameTransport writer(int size) throws ErrnoException, IOException {
        SharedMemory memory = SharedMemory.create("VSI guest frame", size);
        ByteBuffer pixels = null;
        try {
            pixels = memory.mapReadWrite();
            if (!memory.setProtect(OsConstants.PROT_READ)) throw new IOException("Unable to protect frame buffer");
            return new FrameTransport(memory, pixels);
        } catch (ErrnoException | RuntimeException | IOException failure) {
            if (pixels != null) SharedMemory.unmap(pixels);
            memory.close();
            throw failure;
        }
    }

    static FrameTransport reader(Bundle packet) throws ErrnoException, IOException {
        SharedMemory memory = packet.getParcelable("memory");
        if (memory == null) throw new IOException("Missing frame buffer");
        try { return new FrameTransport(memory, memory.mapReadOnly()); }
        catch (ErrnoException | RuntimeException failure) { memory.close(); throw failure; }
    }

    @Override public void close() {
        SharedMemory.unmap(pixels);
        memory.close();
    }
}
