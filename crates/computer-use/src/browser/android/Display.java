// Device-side bindings to Android's accessibility and input APIs.
// Commands arrive over the launching ADB stream. There is no listening
// socket, installed package, arbitrary method dispatch or filesystem API.
package org.cyberhand;

import android.accessibilityservice.AccessibilityServiceInfo;
import android.app.UiAutomation;
import android.graphics.Rect;
import android.os.Bundle;
import android.os.Looper;
import android.os.SystemClock;
import android.view.InputDevice;
import android.view.KeyCharacterMap;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.accessibility.AccessibilityNodeInfo;
import java.io.DataInputStream;
import java.io.DataOutputStream;
import java.io.EOFException;
import java.io.FileDescriptor;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.HashSet;
import org.json.JSONArray;
import org.json.JSONObject;

public final class Display {
    private final UiAutomation ui;
    private final HashSet<String> packages = new HashSet<>();
    private final ArrayList<AccessibilityNodeInfo> nodes = new ArrayList<>();
    private int remaining;
    private long down;
    private MotionEvent held;

    // The public SDK hands UiAutomation to an installed instrumentation
    // package. An app_process client uses the system's shell constructor
    // instead. Fail closed on a platform that does not expose that API.
    private Display(Looper looper) throws Exception {
        Object connection = Class.forName("android.app.UiAutomationConnection").getConstructor().newInstance();
        Class<?> contract = Class.forName("android.app.IUiAutomationConnection");
        ui = UiAutomation.class.getConstructor(Looper.class, contract).newInstance(looper, connection);
        UiAutomation.class.getMethod("connect", int.class).invoke(ui,
            UiAutomation.FLAG_DONT_SUPPRESS_ACCESSIBILITY_SERVICES);
        AccessibilityServiceInfo info = ui.getServiceInfo();
        info.flags |= AccessibilityServiceInfo.FLAG_REPORT_VIEW_IDS
                    | AccessibilityServiceInfo.FLAG_INCLUDE_NOT_IMPORTANT_VIEWS;
        ui.setServiceInfo(info);
    }

    private String string(CharSequence value) throws Exception {
        if (value == null) return "";
        int length = Math.min(4096, value.length());
        remaining -= length;
        if (remaining < 0) throw new Exception("Android tree text limit");
        return value.subSequence(0, length).toString();
    }

    private boolean allowed(AccessibilityNodeInfo node) {
        return node != null && node.getPackageName() != null && packages.contains(node.getPackageName().toString());
    }

    // SDK 36 adds a mixed state. Keep the older boolean API behind
    // the runtime version check on devices with the original contract.
    @SuppressWarnings("deprecation")
    private static int checked(AccessibilityNodeInfo node) {
        if (android.os.Build.VERSION.SDK_INT >= 36) return node.getChecked();
        return node.isChecked() ? 1 : 0;
    }

    // Children are emitted in accessibility traversal order. Rust
    // handles selector evaluation. Node references last one read only.
    private void collect(AccessibilityNodeInfo node, JSONArray rows, int parent, int depth) throws Exception {
        if (!allowed(node) || !node.isVisibleToUser()) return;
        if (depth > 64 || nodes.size() >= 4096) throw new Exception("tree limit");
        int index = nodes.size();
        nodes.add(node);
        Rect box = new Rect();
        node.getBoundsInScreen(box);
        JSONObject row = new JSONObject();
        row.put("parent", parent);
        row.put("bounds", new JSONObject().put("x", box.left).put("y", box.top)
            .put("width", box.width()).put("height", box.height()));
        row.put("pkg", string(node.getPackageName()));
        row.put("clazz", string(node.getClassName()));
        row.put("text", node.isPassword() ? "" : string(node.getText()));
        row.put("res", string(node.getViewIdResourceName()));
        row.put("desc", string(node.getContentDescription()));
        row.put("enabled", node.isEnabled()).put("clickable", node.isClickable());
        int state = checked(node);
        row.put("checkable", node.isCheckable()).put("checked", state == AccessibilityNodeInfo.CHECKED_STATE_TRUE);
        row.put("mixed", state == AccessibilityNodeInfo.CHECKED_STATE_PARTIAL);
        row.put("focusable", node.isFocusable()).put("focused", node.isFocused());
        row.put("selected", node.isSelected()).put("longClickable", node.isLongClickable());
        row.put("scrollable", node.isScrollable());
        rows.put(row);
        int count = node.getChildCount();
        for (int i = 0; i < count; i++) collect(node.getChild(i), rows, index, depth + 1);
    }

    private void setText(AccessibilityNodeInfo node, String text) throws Exception {
        Bundle args = new Bundle();
        args.putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, text);
        if (!node.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, args))
            throw new Exception("cannot set text");
    }

    private void type(AccessibilityNodeInfo root, String input) throws Exception {
        KeyEvent[] events = KeyCharacterMap.load(KeyCharacterMap.VIRTUAL_KEYBOARD).getEvents(input.toCharArray());
        if (events != null) {
            for (KeyEvent event : events) {
                if (!ui.injectInputEvent(event, true)) throw new Exception("key rejected");
            }
            return;
        }
        // Characters absent from the virtual keyboard can be entered
        // via the focused editable's selected range. Never reconstruct
        // a password from the masked representation Android supplies.
        AccessibilityNodeInfo field = root.findFocus(AccessibilityNodeInfo.FOCUS_INPUT);
        if (!allowed(field) || !field.isEditable() || field.isPassword()) throw new Exception("cannot type text");
        CharSequence old = field.getText();
        String text = old == null || field.isShowingHintText() ? "" : old.toString();
        int a = field.getTextSelectionStart(), b = field.getTextSelectionEnd();
        if (a < 0 || b < 0 || a > text.length() || b > text.length()) a = b = text.length();
        setText(field, text.substring(0, Math.min(a, b)) + input + text.substring(Math.max(a, b)));
        int next = Math.min(a, b) + input.length();
        Bundle selection = new Bundle();
        selection.putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_START_INT, next);
        selection.putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_END_INT, next);
        field.performAction(AccessibilityNodeInfo.ACTION_SET_SELECTION, selection);
    }

    // Only one frame is in flight. No list of future input is ever
    // queued on the device. A lost stream cancels any fingers still down.
    private void touch(int action, JSONArray points) throws Exception {
        int n = points.length();
        MotionEvent.PointerCoords[] coords = new MotionEvent.PointerCoords[n];
        MotionEvent.PointerProperties[] props = new MotionEvent.PointerProperties[n];
        for (int i = 0; i < n; i++) {
            MotionEvent.PointerProperties p = props[i] = new MotionEvent.PointerProperties();
            p.id = i;
            p.toolType = MotionEvent.TOOL_TYPE_FINGER;
            MotionEvent.PointerCoords c = coords[i] = new MotionEvent.PointerCoords();
            c.x = (float) points.getJSONObject(i).getDouble("x");
            c.y = (float) points.getJSONObject(i).getDouble("y");
            c.size = c.pressure = 1f;
        }
        long now = SystemClock.uptimeMillis();
        if (action == MotionEvent.ACTION_DOWN) down = now;
        MotionEvent event = MotionEvent.obtain(down, now, action, n, props, coords,
            0, 0, 1, 1, 0, 0, InputDevice.SOURCE_TOUCHSCREEN, 0);
        if (!ui.injectInputEvent(event, action != MotionEvent.ACTION_MOVE)) throw new Exception("touch rejected");
        if (held != null) held.recycle();
        if (action == MotionEvent.ACTION_UP) {
            held = null;
            event.recycle();
        } else {
            held = event;
        }
    }

    private void cancel() {
        if (held != null) {
            held.setAction(MotionEvent.ACTION_CANCEL);
            ui.injectInputEvent(held, false);
            held.recycle();
            held = null;
        }
    }

    private Object call(JSONObject request) throws Exception {
        String op = request.getString("op");
        if (op.equals("configure")) {
            if (!packages.isEmpty()) throw new Exception("already configured");
            JSONArray names = request.getJSONArray("packages");
            for (int i = 0; i < names.length(); i++) packages.add(names.getString(i));
            return true;
        }
        if (op.equals("tree")) {
            nodes.clear();
            remaining = 524288;
            JSONArray rows = new JSONArray();
            collect(ui.getRootInActiveWindow(), rows, -1, 0);
            return rows;
        }
        if (op.equals("touch") && held != null) {
            touch(request.getInt("action"), request.getJSONArray("points"));
            return true;
        }
        AccessibilityNodeInfo root = ui.getRootInActiveWindow();
        if (!allowed(root)) throw new Exception("active Android app is not authorized");
        if (request.has("node")) {
            AccessibilityNodeInfo node = nodes.get(request.getInt("node"));
            nodes.clear();
            Rect before = new Rect(), after = new Rect();
            node.getBoundsInScreen(before);
            if (!node.refresh() || !allowed(node) || root.getWindowId() != node.getWindowId() || !node.isVisibleToUser())
                throw new Exception("Android element detached");
            node.getBoundsInScreen(after);
            if (!before.equals(after)) throw new Exception("Android element moved");
            if (op.equals("fill")) {
                setText(node, request.getString("text"));
                return true;
            }
        }
        if (op.equals("touch")) {
            touch(request.getInt("action"), request.getJSONArray("points"));
        } else if (op.equals("type")) {
            type(root, request.getString("text"));
        } else if (op.equals("press")) {
            int key = KeyEvent.keyCodeFromString(request.getString("key"));
            if (key == KeyEvent.KEYCODE_UNKNOWN) throw new Exception("unknown Android key");
            long now = SystemClock.uptimeMillis();
            KeyEvent start = new KeyEvent(now, now, KeyEvent.ACTION_DOWN, key, 0, 0,
                KeyCharacterMap.VIRTUAL_KEYBOARD, 0, 0, InputDevice.SOURCE_KEYBOARD);
            if (!ui.injectInputEvent(start, true) ||
                !ui.injectInputEvent(KeyEvent.changeAction(start, KeyEvent.ACTION_UP), true))
                throw new Exception("key rejected");
        } else {
            throw new Exception("unknown Android operation");
        }
        return true;
    }

    // Platform startup can print diagnostics before the ready marker.
    // Once ready, every frame is a bounded big-endian length and UTF-8
    // body. stdout is used directly, independent of app_process logging.
    private void serve() throws Exception {
        DataInputStream input = new DataInputStream(new FileInputStream(FileDescriptor.in));
        DataOutputStream output = new DataOutputStream(new FileOutputStream(FileDescriptor.out));
        output.writeBytes("CHUI1\n");
        for (;;) {
            int length;
            try { length = input.readInt(); } catch (EOFException done) { return; }
            if (length <= 0 || length > 262144) return;
            byte[] data = new byte[length];
            input.readFully(data);
            JSONObject reply = new JSONObject();
            try {
                Object value = call(new JSONObject(new String(data, StandardCharsets.UTF_8)));
                reply.put("result", value);
            } catch (Exception failed) {
                cancel();
                reply.put("error", failed.getClass() == Exception.class ? failed.getMessage() : "Android platform call failed");
            }
            byte[] response = reply.toString().getBytes(StandardCharsets.UTF_8);
            if (response.length > 4194304)
                response = "{\"error\":\"Android tree exceeds 4 MiB\"}".getBytes(StandardCharsets.UTF_8);
            output.writeInt(response.length);
            output.write(response);
        }
    }

    // app_process omits the application's main looper. The framework's
    // accessibility client posts to it even when UiAutomation receives a
    // separate callback looper. Keep the blocking ADB reads off that thread.
    @SuppressWarnings("deprecation")
    public static void main(String[] args) {
        Looper.prepareMainLooper();
        new Thread(() -> {
            try {
                Display display = new Display(Looper.getMainLooper());
                try {
                    display.serve();
                } finally {
                    display.cancel();
                    UiAutomation.class.getMethod("disconnect").invoke(display.ui);
                }
            } catch (Exception problem) {
                problem.printStackTrace();
                System.exit(1);
            }
            // The non-quittable main looper belongs solely to this
            // short-lived process. EOF ends its lifetime with the stream.
            System.exit(0);
        }, "CyberHandDisplay").start();
        Looper.loop();
    }
}
