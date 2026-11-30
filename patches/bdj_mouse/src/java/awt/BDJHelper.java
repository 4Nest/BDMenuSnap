package java.awt;

import java.awt.event.InvocationEvent;
import java.awt.event.KeyEvent;
import java.awt.event.KeyListener;
import java.awt.event.MouseEvent;
import java.awt.event.MouseListener;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.lang.reflect.Modifier;
import java.util.ArrayList;
import java.util.Collection;
import java.util.HashMap;
import java.util.HashSet;
import java.util.IdentityHashMap;
import java.util.Iterator;
import java.util.List;
import java.util.Map;
import java.util.Set;
import org.videolan.GUIManager;
import org.videolan.Libbluray;
import org.videolan.Logger;
import org.videolan.PlaylistInfo;
import org.videolan.PortingHelper;
import org.videolan.StreamInfo;
import org.videolan.TIClip;

/**
 * libbluray 1.3.2 BD-J 鼠标交互全面增强补丁（v2）：
 * 1. 快速自校准视频流分辨率（250ms 缓存，含 4K UHD 2160p format=8 与 1080p 动态菜单背景切换），
 *    根治 4K BD-J 光盘鼠标坐标偏移 2 倍导致点偏的问题。
 * 2. 修正 Libbluray.class 错序派发 PRESSED -> CLICKED -> RELEASED 的时序 Bug，还原标准 AWT
 *    PRESSED -> RELEASED -> CLICKED 顺序；点击前自动同步目标坐标 MOUSE_MOVED；补全跨组件
 *    MOUSE_ENTERED / MOUSE_EXITED 通知。
 * 3. GRIN 引擎（com.hdcookbook.grin）增强：兼容空 mouseRects 数组、递归累加 Translator 动态平移偏移、
 *    从各状态独有高亮 Feature 的真实包围盒自动推导并补齐按钮热区。
 * 4. 标准 HAVi（HNavigable / HActionable）无 MouseListener 按钮通用支持：悬停聚焦、左键激活。
 * 5. Universal Radius 商业 BD-J 框架（环球 / 梦工厂等）通用反射鼠标桥接：
 *    零硬编码混淆短名，自动定位活动 Presentation 与控件树，实现鼠标悬停高亮与左键单击直进。
 */
public class BDJHelper {

    public static EventDispatchThread getEventDispatchThread(EventQueue eq) {
        if (eq != null) {
            return eq.getDispatchThread();
        }
        return null;
    }

    public static void stopEventQueue(EventQueue eq) {
        EventDispatchThread t = eq.getDispatchThread();
        if (t != null && t.isAlive()) {
            final long timeout = 5000L;
            final Object lock = new Object();
            Runnable r = new Runnable() {
                public void run() {
                    synchronized (lock) {
                        lock.notifyAll();
                    }
                }
            };
            synchronized (lock) {
                eq.postEvent(new InvocationEvent(Toolkit.getDefaultToolkit(), r));
                try {
                    lock.wait(timeout);
                } catch (InterruptedException e) {
                }
            }

            t.stopDispatching();
            if (t.isAlive()) {
                t.interrupt();
            }
            try {
                t.join(1000L);
            } catch (InterruptedException e) {
            }
            if (t.isAlive()) {
                logger.error("stopEventQueue() failed for " + t);
                PortingHelper.stopThread(t);
            }
        }
    }

    private static int mouseX = 0;
    private static int mouseY = 0;
    private static int mouseMask = 0;
    private static int lastMovedX = Integer.MIN_VALUE;
    private static int lastMovedY = Integer.MIN_VALUE;
    private static boolean pendingClick = false;
    private static boolean deferredClick = false;
    private static Component lastHoverTarget = null;

    // 缓存当前播放片段的视频分辨率（250ms 刷新，兼容 4K 正片 <-> 1080p 菜单背景快速切换）
    private static int cachedPlaylist = -1;
    private static int cachedPlayItem = -1;
    private static int cachedVidW = 0;
    private static int cachedVidH = 0;
    private static long lastQueryMs = 0L;

    private static int[] queryVideoSize() {
        long now = System.currentTimeMillis();
        try {
            int pl = Libbluray.readPSR(6);
            int pi = Libbluray.readPSR(7);
            if (pl == cachedPlaylist && pi == cachedPlayItem && cachedVidW > 0 && (now - lastQueryMs) < 250L) {
                return new int[] { cachedVidW, cachedVidH };
            }
            cachedPlaylist = pl;
            cachedPlayItem = pi;
            lastQueryMs = now;
            if (pl >= 0) {
                PlaylistInfo info = Libbluray.getPlaylistInfo(pl);
                if (info != null) {
                    TIClip[] clips = info.getClips();
                    if (clips != null && clips.length > 0) {
                        int idx = (pi >= 0 && pi < clips.length) ? pi : 0;
                        StreamInfo[] vs = clips[idx].getVideoStreams();
                        if (vs != null && vs.length > 0) {
                            byte fmt = vs[0].getFormat();
                            int w = 0;
                            int h = 0;
                            switch (fmt) {
                                case 1:
                                case 3:
                                    w = 720; h = 480; break;
                                case 2:
                                case 7:
                                    w = 720; h = 576; break;
                                case 5:
                                    w = 1280; h = 720; break;
                                case 4:
                                case 6:
                                    w = 1920; h = 1080; break;
                                case 8:
                                    // BLURAY_VIDEO_FORMAT_2160P (4K UHD)
                                    w = 3840; h = 2160; break;
                                default:
                                    Dimension d = vs[0].getVideoSize();
                                    if (d != null) {
                                        w = d.width;
                                        h = d.height;
                                    }
                                    break;
                            }
                            if (w > 0 && h > 0) {
                                cachedVidW = w;
                                cachedVidH = h;
                                return new int[] { w, h };
                            }
                        }
                    }
                }
            }
        } catch (Throwable t) {
        }
        return null;
    }

    private static int[] mapToRootCoords(int x, int y, BDRootWindow root) {
        if (root == null) {
            return new int[] { x, y };
        }
        int rw = root.getWidth();
        int rh = root.getHeight();
        if (rw <= 0 || rh <= 0) {
            return new int[] { x, y };
        }
        int[] vs = queryVideoSize();
        if (vs != null && vs[0] > 0 && vs[1] > 0 && (vs[0] != rw || vs[1] != rh)) {
            int sx = (int) Math.round(((double) x * (double) rw) / (double) vs[0]);
            int sy = (int) Math.round(((double) y * (double) rh) / (double) vs[1]);
            if (sx < 0) sx = 0;
            if (sy < 0) sy = 0;
            if (sx >= rw) sx = rw - 1;
            if (sy >= rh) sy = rh - 1;
            return new int[] { sx, sy };
        }
        if (x > rw || y > rh) {
            if (x <= rw * 2 && y <= rh * 2) {
                return new int[] { x / 2, y / 2 };
            }
        }
        return new int[] { x, y };
    }

    private static boolean hasMouseListeners(Component c) {
        if (c == null) return false;
        try {
            if (c.getMouseListeners().length > 0 || c.getMouseMotionListeners().length > 0) {
                return true;
            }
        } catch (Throwable t) {
        }
        return false;
    }

    private static boolean isHaviInteractive(Component c) {
        if (c == null) return false;
        Class cls = c.getClass();
        while (cls != null) {
            Class[] ifaces = cls.getInterfaces();
            for (int i = 0; i < ifaces.length; i++) {
                String n = ifaces[i].getName();
                if ("org.havi.ui.HNavigable".equals(n) || "org.havi.ui.HActionable".equals(n)) {
                    return true;
                }
            }
            cls = cls.getSuperclass();
        }
        return false;
    }

    private static Component findMouseTarget(Container root, int x, int y) {
        if (root == null) return null;
        try {
            Component hit = root.findComponentAt(x, y);
            Component cur = hit;
            while (cur != null) {
                if (hasMouseListeners(cur)) {
                    return cur;
                }
                if (cur == root) break;
                cur = cur.getParent();
            }
            // 未命中显式 MouseListener 时，若命中标准 HAVi 可交互控件也返回它
            cur = hit;
            while (cur != null) {
                if (cur != root && cur.isVisible() && cur.isEnabled() && isHaviInteractive(cur)) {
                    return cur;
                }
                if (cur == root) break;
                cur = cur.getParent();
            }
            int count = root.getComponentCount();
            for (int i = 0; i < count; i++) {
                Component child = root.getComponent(i);
                if (child != null && child.isVisible() && hasMouseListeners(child)) {
                    return child;
                }
            }
        } catch (Throwable t) {
        }
        return null;
    }

    private static int[] toLocalCoords(Component target, Component root, int rx, int ry) {
        int lx = rx;
        int ly = ry;
        Component cur = target;
        while (cur != null && cur != root) {
            lx -= cur.getX();
            ly -= cur.getY();
            cur = cur.getParent();
        }
        return new int[] { lx, ly };
    }

    // ---- 通用反射工具 ----

    private static Field findField(Class cls, String name) {
        Class c = cls;
        while (c != null) {
            try {
                Field f = c.getDeclaredField(name);
                f.setAccessible(true);
                return f;
            } catch (NoSuchFieldException e) {
                c = c.getSuperclass();
            }
        }
        return null;
    }

    private static Object getFieldVal(Object obj, String name) {
        if (obj == null) return null;
        try {
            Field f = findField(obj.getClass(), name);
            return (f != null) ? f.get(obj) : null;
        } catch (Throwable t) {
            return null;
        }
    }

    private static Method findNoArgMethod(Class cls, String name) {
        try {
            Method m = cls.getMethod(name, new Class[0]);
            m.setAccessible(true);
            return m;
        } catch (Throwable t) {
            return null;
        }
    }

    private static int invokeIntNoArg(Object obj, String name, int fallback) {
        try {
            Method m = findNoArgMethod(obj.getClass(), name);
            if (m != null) {
                Object r = m.invoke(obj, new Object[0]);
                if (r instanceof Integer) {
                    return ((Integer) r).intValue();
                }
            }
        } catch (Throwable t) {
        }
        return fallback;
    }

    private static boolean invokeBoolNoArg(Object obj, String name, boolean fallback) {
        try {
            Method m = findNoArgMethod(obj.getClass(), name);
            if (m != null) {
                Object r = m.invoke(obj, new Object[0]);
                if (r instanceof Boolean) {
                    return ((Boolean) r).booleanValue();
                }
            }
        } catch (Throwable t) {
        }
        return fallback;
    }

    // ---- 标准 GRIN 引擎 (com.hdcookbook.grin) 缺失 mouseRects 自动推导补全 ----

    private static final class LeafHit {
        final Object feat;
        final int dx;
        final int dy;

        LeafHit(Object feat, int dx, int dy) {
            this.feat = feat;
            this.dx = dx;
            this.dy = dy;
        }
    }

    private static int readIntFieldOrDefault(Object obj, String name, int defVal) {
        Object v = getFieldVal(obj, name);
        return (v instanceof Integer) ? ((Integer) v).intValue() : defVal;
    }

    private static void collectLeafFeatures(Object feat, int dx, int dy, List out, int depth) {
        if (feat == null || depth > 14) return;
        String cn = feat.getClass().getName();
        if (cn.endsWith(".FixedImage") || cn.endsWith(".Text") || cn.endsWith(".Box") || cn.endsWith(".ImageSequence")) {
            out.add(new LeafHit(feat, dx, dy));
            return;
        }
        if (cn.endsWith(".Translator")) {
            // 累加 Translator 当前平移模型位移，修复动态滑动面板按钮坐标错位
            int tx = 0;
            int ty = 0;
            Object model = getFieldVal(feat, "model");
            if (model != null) {
                int ox = readIntFieldOrDefault(feat, "fx", 0);
                int oy = readIntFieldOrDefault(feat, "fy", 0);
                int cx = readIntFieldOrDefault(model, "curX", ox);
                int cy = readIntFieldOrDefault(model, "curY", oy);
                if (cx == 0 && cy == 0) {
                    Object vals = getFieldVal(model, "currValues");
                    if (vals instanceof int[]) {
                        int[] iv = (int[]) vals;
                        if (iv.length >= 2) {
                            cx = iv[0];
                            cy = iv[1];
                        }
                    }
                }
                tx = cx - ox;
                ty = cy - oy;
            }
            Object sub = getFieldVal(feat, "part");
            if (sub != null && sub != feat) {
                collectLeafFeatures(sub, dx + tx, dy + ty, out, depth + 1);
            }
            return;
        }
        if (cn.endsWith(".Group")) {
            Object parts = getFieldVal(feat, "parts");
            if (parts instanceof Object[]) {
                Object[] arr = (Object[]) parts;
                for (int i = 0; i < arr.length; i++) {
                    collectLeafFeatures(arr[i], dx, dy, out, depth + 1);
                }
            }
            return;
        }
        if (cn.endsWith(".Assembly")) {
            Object cur = getFieldVal(feat, "currentFeature");
            if (cur != null) {
                collectLeafFeatures(cur, dx, dy, out, depth + 1);
            }
            return;
        }
        // Modifier 子类（Fade / Clipped / SetTarget 等）持有单个子 feature 字段 "part"
        Object sub = getFieldVal(feat, "part");
        if (sub != null && sub != feat) {
            collectLeafFeatures(sub, dx, dy, out, depth + 1);
        }
    }

    private static Rectangle leafBounds(LeafHit hit) {
        Object feat = hit.feat;
        if (feat == null) return null;
        Rectangle r = null;
        String cn = feat.getClass().getName();
        if (cn.endsWith(".FixedImage")) {
            Object sb = getFieldVal(feat, "scaledBounds");
            if (sb instanceof Rectangle && ((Rectangle) sb).width > 0 && ((Rectangle) sb).height > 0) {
                r = new Rectangle((Rectangle) sb);
            } else {
                Object pl = getFieldVal(feat, "placement");
                if (pl instanceof Rectangle && ((Rectangle) pl).width > 0 && ((Rectangle) pl).height > 0) {
                    r = new Rectangle((Rectangle) pl);
                }
            }
        } else if (cn.endsWith(".Text")) {
            Object ax = getFieldVal(feat, "alignedX");
            Object ay = getFieldVal(feat, "alignedY");
            Object w = getFieldVal(feat, "width");
            Object h = getFieldVal(feat, "height");
            if (ax instanceof Integer && ay instanceof Integer && w instanceof Integer && h instanceof Integer) {
                int iw = ((Integer) w).intValue();
                int ih = ((Integer) h).intValue();
                if (iw > 0 && ih > 0) {
                    r = new Rectangle(((Integer) ax).intValue(), ((Integer) ay).intValue(), iw, ih);
                }
            }
        } else if (cn.endsWith(".Box")) {
            Object bx = getFieldVal(feat, "x");
            Object by = getFieldVal(feat, "y");
            Object bw = getFieldVal(feat, "width");
            Object bh = getFieldVal(feat, "height");
            if (bx instanceof Integer && by instanceof Integer && bw instanceof Integer && bh instanceof Integer) {
                int iw = ((Integer) bw).intValue();
                int ih = ((Integer) bh).intValue();
                if (iw > 0 && ih > 0) {
                    r = new Rectangle(((Integer) bx).intValue(), ((Integer) by).intValue(), iw, ih);
                }
            }
        } else if (cn.endsWith(".ImageSequence")) {
            Object pls = getFieldVal(feat, "placements");
            if (pls instanceof Rectangle[]) {
                Rectangle[] arr = (Rectangle[]) pls;
                for (int i = 0; i < arr.length; i++) {
                    if (arr[i] != null && arr[i].width > 0 && arr[i].height > 0) {
                        r = new Rectangle(arr[i]);
                        break;
                    }
                }
            }
        }
        if (r != null && (hit.dx != 0 || hit.dy != 0)) {
            r.translate(hit.dx, hit.dy);
        }
        return r;
    }

    private static Rectangle unionBounds(List hits) {
        Rectangle acc = null;
        for (int i = 0; i < hits.size(); i++) {
            Rectangle r = leafBounds((LeafHit) hits.get(i));
            if (r == null) continue;
            // 忽略占据大半屏幕的整屏背景图
            if (r.width >= 1600 && r.height >= 900) continue;
            if (acc == null) {
                acc = new Rectangle(r);
            } else {
                acc.add(r);
            }
        }
        return acc;
    }

    private static void ensureGrinMouseRects(Component target) {
        if (target == null) return;
        try {
            MouseListener[] mls = target.getMouseListeners();
            if (mls == null || mls.length == 0) return;
            for (int li = 0; li < mls.length; li++) {
                Object ml = mls[li];
                if (ml == null) continue;
                Object show = getFieldVal(ml, "show");
                if (show == null || !show.getClass().getName().endsWith(".grin.Show")) continue;
                Object seg = getFieldVal(show, "currentSegment");
                if (seg == null) continue;
                Object rcsObj = getFieldVal(seg, "rcHandlers");
                if (!(rcsObj instanceof Object[])) continue;
                Object[] rcs = (Object[]) rcsObj;
                for (int ri = 0; ri < rcs.length; ri++) {
                    Object rc = rcs[ri];
                    if (rc == null || !rc.getClass().getName().endsWith(".VisualRCHandler")) continue;
                    Field fMr = findField(rc.getClass(), "mouseRects");
                    Field fMs = findField(rc.getClass(), "mouseRectStates");
                    if (fMr == null || fMs == null) continue;
                    Object curMr = fMr.get(rc);
                    // 仅当未定义或为空数组时才自动推导补齐
                    if (curMr instanceof Rectangle[] && ((Rectangle[]) curMr).length > 0) continue;

                    Object sfObj = getFieldVal(rc, "selectFeatures");
                    if (!(sfObj instanceof Object[])) continue;
                    Object[] selectFeatures = (Object[]) sfObj;
                    int n = selectFeatures.length;
                    if (n == 0) continue;

                    List stateHits = new ArrayList(n);
                    Map freq = new HashMap();
                    for (int s = 0; s < n; s++) {
                        List hits = new ArrayList();
                        collectLeafFeatures(selectFeatures[s], 0, 0, hits, 0);
                        stateHits.add(hits);
                        Set seenInState = new HashSet();
                        for (int k = 0; k < hits.size(); k++) {
                            Object lf = ((LeafHit) hits.get(k)).feat;
                            if (seenInState.add(lf)) {
                                Integer c = (Integer) freq.get(lf);
                                freq.put(lf, Integer.valueOf(c == null ? 1 : c.intValue() + 1));
                            }
                        }
                    }

                    List rects = new ArrayList();
                    List states = new ArrayList();
                    for (int s = 0; s < n; s++) {
                        List all = (List) stateHits.get(s);
                        List unique = new ArrayList();
                        for (int k = 0; k < all.size(); k++) {
                            LeafHit lh = (LeafHit) all.get(k);
                            Integer c = (Integer) freq.get(lh.feat);
                            if (c != null && c.intValue() == 1) {
                                unique.add(lh);
                            }
                        }
                        Rectangle r = unionBounds(unique.isEmpty() ? all : unique);
                        if (r != null && r.width > 0 && r.height > 0) {
                            int padX = 8;
                            int padY = Math.min(8, Math.max(4, (36 - r.height) / 2));
                            r = new Rectangle(
                                Math.max(0, r.x - padX),
                                Math.max(0, r.y - padY),
                                r.width + padX * 2,
                                r.height + padY * 2
                            );
                            rects.add(r);
                            states.add(Integer.valueOf(s));
                        }
                    }

                    if (!rects.isEmpty()) {
                        Rectangle[] mrArr = new Rectangle[rects.size()];
                        int[] msArr = new int[states.size()];
                        for (int k = 0; k < rects.size(); k++) {
                            mrArr[k] = (Rectangle) rects.get(k);
                            msArr[k] = ((Integer) states.get(k)).intValue();
                        }
                        fMr.set(rc, mrArr);
                        fMs.set(rc, msArr);
                    }
                }
            }
        } catch (Throwable t) {
        }
    }

    // ---- Universal Radius 商业框架（环球 / 梦工厂等）通用递归反射鼠标桥接 ----

    private static final class RadiusFocusStep {
        final Object owner;
        final Method method;
        final Object target;

        RadiusFocusStep(Object owner, Method method, Object target) {
            this.owner = owner;
            this.method = method;
            this.target = target;
        }
    }

    private static final class RadiusCandidate {
        final List focusChain; // 从顶层 Presentation 到最终命中叶子按钮的顺序聚焦链
        final Object widget;
        final long area;

        RadiusCandidate(List focusChain, Object widget, long area) {
            this.focusChain = focusChain;
            this.widget = widget;
            this.area = area;
        }
    }

    private static boolean looksLikeRadiusWidget(Object obj) {
        if (obj == null) return false;
        Class c = obj.getClass();
        return findNoArgMethod(c, "getX") != null
            && findNoArgMethod(c, "getY") != null
            && findNoArgMethod(c, "getWidth") != null
            && findNoArgMethod(c, "getHeight") != null
            && findNoArgMethod(c, "isVisible") != null
            && findNoArgMethod(c, "isEnabled") != null;
    }

    /// 检查 Radius 控件及其所有父容器是否均可见，避免隐藏的子面板按钮被误点。
    private static boolean isRadiusWidgetTreeVisible(Object widget) {
        Object cur = widget;
        for (int depth = 0; depth < 12 && cur != null; depth++) {
            if (!invokeBoolNoArg(cur, "isVisible", false)) {
                return false;
            }
            Object parent = null;
            Class cls = cur.getClass();
            Class base = cls;
            while (base.getSuperclass() != null && base.getSuperclass() != Object.class) {
                base = base.getSuperclass();
            }
            Class scan = cls;
            while (scan != null && scan != Object.class && parent == null) {
                Field[] fs = scan.getDeclaredFields();
                for (int i = 0; i < fs.length; i++) {
                    Field f = fs[i];
                    if (Modifier.isStatic(f.getModifiers())) continue;
                    if (f.getType() == base) {
                        try {
                            f.setAccessible(true);
                            Object v = f.get(cur);
                            if (v != null && v != cur) {
                                parent = v;
                                break;
                            }
                        } catch (Throwable t) {
                        }
                    }
                }
                scan = scan.getSuperclass();
            }
            cur = parent;
        }
        return true;
    }

    /// 查找 Presentation 上唯一的 `public Widget focusMethod(Widget)` 焦点切换方法。
    private static Method findRadiusFocusMethod(Class presClass, Class widgetClass) {
        Method[] ms = presClass.getMethods();
        for (int i = 0; i < ms.length; i++) {
            Method m = ms[i];
            if (Modifier.isStatic(m.getModifiers())) continue;
            Class[] ps = m.getParameterTypes();
            if (ps.length == 1
                && ps[0].isAssignableFrom(widgetClass)
                && m.getReturnType() == ps[0]) {
                m.setAccessible(true);
                return m;
            }
        }
        return null;
    }

    /// 查找容器型 Radius Widget（如菜单栏 / 列表框）上唯一的 `public boolean focusChild(Widget)` 方法。
    private static Method findRadiusContainerFocusMethod(Class containerClass, Class childWidgetClass) {
        Method[] ms = containerClass.getMethods();
        for (int i = 0; i < ms.length; i++) {
            Method m = ms[i];
            if (Modifier.isStatic(m.getModifiers())) continue;
            if (m.getReturnType() != Boolean.TYPE) continue;
            Class[] ps = m.getParameterTypes();
            if (ps.length == 1 && ps[0].isAssignableFrom(childWidgetClass) && ps[0] != Object.class) {
                m.setAccessible(true);
                return m;
            }
        }
        return null;
    }

    /// 读取容器型 Radius Widget 内部的子 Widget 集合字段。
    private static Collection findRadiusChildCollection(Object container) {
        Class scan = container.getClass();
        while (scan != null && scan != Object.class) {
            Field[] fs = scan.getDeclaredFields();
            for (int i = 0; i < fs.length; i++) {
                Field f = fs[i];
                if (Modifier.isStatic(f.getModifiers())) continue;
                if (!Collection.class.isAssignableFrom(f.getType())) continue;
                try {
                    f.setAccessible(true);
                    Object v = f.get(container);
                    if (v instanceof Collection) {
                        Collection col = (Collection) v;
                        if (!col.isEmpty() && col.size() <= 256) {
                            Object first = col.iterator().next();
                            if (looksLikeRadiusWidget(first)) {
                                return col;
                            }
                        }
                    }
                } catch (Throwable t) {
                }
            }
            scan = scan.getSuperclass();
        }
        return null;
    }

    /// 递归遍历 Radius 控件树（支持多层嵌套菜单栏/列表框），匹配坐标并记录完整聚焦链。
    private static RadiusCandidate searchRadiusWidgetRecursive(
        Object item,
        List prefixChain,
        int mx,
        int my,
        int depth
    ) {
        if (item == null || depth > 8) return null;
        if (!invokeBoolNoArg(item, "isEnabled", false)) return null;
        if (!isRadiusWidgetTreeVisible(item)) return null;

        int wx = invokeIntNoArg(item, "getX", -99999);
        int wy = invokeIntNoArg(item, "getY", -99999);
        int ww = invokeIntNoArg(item, "getWidth", 0);
        int wh = invokeIntNoArg(item, "getHeight", 0);

        if (MOUSE_DEBUG) {
            System.err.println("[BDMS_MOUSE]   " + (depth > 0 ? "  child " : "widget ")
                + item.getClass().getName() + " rect=(" + wx + "," + wy + "," + ww + "x" + wh + ")");
        }

        // 先尝试递归钻入子控件列表（菜单栏 / 列表框优先命中内部具体按钮）
        RadiusCandidate bestChild = null;
        Collection children = findRadiusChildCollection(item);
        if (children != null) {
            Method childFocusM = null;
            Iterator it = children.iterator();
            while (it.hasNext()) {
                Object ch = it.next();
                if (ch == null || ch == item) continue;
                if (childFocusM == null) {
                    childFocusM = findRadiusContainerFocusMethod(item.getClass(), ch.getClass());
                }
                List nextChain = new ArrayList(prefixChain);
                if (childFocusM != null) {
                    nextChain.add(new RadiusFocusStep(item, childFocusM, ch));
                }
                RadiusCandidate cand = searchRadiusWidgetRecursive(ch, nextChain, mx, my, depth + 1);
                if (cand != null && (bestChild == null || cand.area < bestChild.area)) {
                    bestChild = cand;
                }
            }
            if (bestChild != null) {
                return bestChild;
            }
            // 容器本身未命中任何子按钮时，不把大容器面板当作可点击按钮
            return null;
        }

        // 叶子按钮命中检测
        if (ww <= 4 || wh <= 4 || ww >= 1100 || wh >= 450) {
            return null;
        }
        int pad = 8;
        if (mx >= wx - pad && mx <= wx + ww + pad && my >= wy - pad && my <= wy + wh + pad) {
            return new RadiusCandidate(prefixChain, item, (long) ww * (long) wh);
        }
        return null;
    }

    /// 校验 Presentation 是否处于当前活动焦点态（排除已退栈/隐藏页面：其当前焦点控件字段为 null）。
    private static boolean isRadiusPresentationActive(Object pres, Class widgetParamType) {
        boolean foundFocusField = false;
        Class scan = pres.getClass();
        while (scan != null && scan != Object.class) {
            Field[] fs = scan.getDeclaredFields();
            for (int i = 0; i < fs.length; i++) {
                Field f = fs[i];
                if (Modifier.isStatic(f.getModifiers())) continue;
                if (f.getType() == widgetParamType) {
                    foundFocusField = true;
                    try {
                        f.setAccessible(true);
                        if (f.get(pres) != null) {
                            return true;
                        }
                    } catch (Throwable t) {
                    }
                }
            }
            scan = scan.getSuperclass();
        }
        return !foundFocusField;
    }

    /// 检查一个对象是否为当前活动的 Universal Radius Presentation；若是则对 (mx, my) 执行递归命中测试。
    private static RadiusCandidate hitTestRadiusPresentation(Object pres, int mx, int my) {
        if (pres == null) return null;
        Class cls = pres.getClass();
        String cn = cls.getName();
        if (cn.startsWith("java.") || cn.startsWith("javax.") || cn.startsWith("sun.") || cn.startsWith("org.videolan.")) {
            return null;
        }
        RadiusCandidate best = null;
        Class scan = cls;
        while (scan != null && scan != Object.class) {
            Field[] fs = scan.getDeclaredFields();
            for (int i = 0; i < fs.length; i++) {
                Field f = fs[i];
                if (Modifier.isStatic(f.getModifiers())) continue;
                if (!Collection.class.isAssignableFrom(f.getType())) continue;
                try {
                    f.setAccessible(true);
                    Object colObj = f.get(pres);
                    if (!(colObj instanceof Collection)) continue;
                    Collection col = (Collection) colObj;
                    int sz = col.size();
                    if (sz <= 0 || sz > 256) continue;
                    Iterator it = col.iterator();
                    Method focusMethod = null;
                    boolean verifiedList = false;
                    while (it.hasNext()) {
                        Object item = it.next();
                        if (item == null) continue;
                        if (!verifiedList) {
                            if (!looksLikeRadiusWidget(item)) break;
                            focusMethod = findRadiusFocusMethod(cls, item.getClass());
                            if (focusMethod == null) break;
                            if (!isRadiusPresentationActive(pres, focusMethod.getParameterTypes()[0])) break;
                            verifiedList = true;
                            if (MOUSE_DEBUG) {
                                System.err.println("[BDMS_MOUSE] active Radius pres=" + cn + " count=" + sz + " focusM=" + focusMethod.getName());
                            }
                        }
                        List chain = new ArrayList(3);
                        chain.add(new RadiusFocusStep(pres, focusMethod, item));
                        RadiusCandidate cand = searchRadiusWidgetRecursive(item, chain, mx, my, 0);
                        if (cand != null && (best == null || cand.area < best.area)) {
                            best = cand;
                        }
                    }
                } catch (Throwable t) {
                }
            }
            scan = scan.getSuperclass();
        }
        return best;
    }

    private static void collectKeyListenersFromTree(Component c, List out, int depth) {
        if (c == null || depth > 8) return;
        try {
            // 除 KeyListener 外，也将非标准库自定义画布组件本身加入种子，兼容仅用 EventManager 的商业框架
            String cn = c.getClass().getName();
            if (!cn.startsWith("java.") && !cn.startsWith("org.havi.") && !cn.startsWith("org.videolan.")) {
                out.add(c);
            }
            KeyListener[] kls = c.getKeyListeners();
            if (kls != null) {
                for (int i = 0; i < kls.length; i++) {
                    if (kls[i] != null) out.add(kls[i]);
                }
            }
            if (c instanceof Container) {
                Container ct = (Container) c;
                int n = ct.getComponentCount();
                for (int i = 0; i < n; i++) {
                    collectKeyListenersFromTree(ct.getComponent(i), out, depth + 1);
                }
            }
        } catch (Throwable t) {
        }
    }

    /// 沿 KeyListener 对象图（深度 <= 3）查找全部活动的 Universal Radius Presentation 并寻找最精确命中的按钮。
    private static RadiusCandidate findRadiusHit(Component focusOwner, Container root, int mx, int my) {
        List seeds = new ArrayList();
        if (focusOwner != null) collectKeyListenersFromTree(focusOwner, seeds, 0);
        if (root != null) collectKeyListenersFromTree(root, seeds, 0);
        if (seeds.isEmpty()) return null;

        IdentityHashMap visited = new IdentityHashMap();
        List queue = new ArrayList();
        List depths = new ArrayList();
        for (int i = 0; i < seeds.size(); i++) {
            Object s = seeds.get(i);
            if (s != null && !visited.containsKey(s)) {
                visited.put(s, Boolean.TRUE);
                queue.add(s);
                depths.add(Integer.valueOf(0));
            }
        }

        RadiusCandidate best = null;
        int idx = 0;
        while (idx < queue.size() && idx < 96) {
            Object cur = queue.get(idx);
            int d = ((Integer) depths.get(idx)).intValue();
            idx++;

            RadiusCandidate cand = hitTestRadiusPresentation(cur, mx, my);
            if (cand != null && (best == null || cand.area < best.area)) {
                best = cand;
            }
            if (d >= 3) continue;

            Class scan = cur.getClass();
            String cn = scan.getName();
            if (cn.startsWith("java.") || cn.startsWith("javax.") || cn.startsWith("sun.") || cn.startsWith("org.videolan.")) {
                continue;
            }
            while (scan != null && scan != Object.class) {
                Field[] fs = scan.getDeclaredFields();
                for (int i = 0; i < fs.length; i++) {
                    Field f = fs[i];
                    if (Modifier.isStatic(f.getModifiers())) continue;
                    Class ft = f.getType();
                    if (ft.isPrimitive() || ft == String.class) continue;
                    try {
                        f.setAccessible(true);
                        Object v = f.get(cur);
                        if (v == null) continue;
                        if (v instanceof Collection) {
                            Collection col = (Collection) v;
                            if (col.size() <= 32) {
                                Iterator it = col.iterator();
                                while (it.hasNext()) {
                                    Object e = it.next();
                                    if (e != null && !visited.containsKey(e)) {
                                        visited.put(e, Boolean.TRUE);
                                        queue.add(e);
                                        depths.add(Integer.valueOf(d + 1));
                                    }
                                }
                            }
                        } else if (!visited.containsKey(v)) {
                            visited.put(v, Boolean.TRUE);
                            queue.add(v);
                            depths.add(Integer.valueOf(d + 1));
                        }
                    } catch (Throwable t) {
                    }
                }
                scan = scan.getSuperclass();
            }
        }
        return best;
    }

    private static void postEnterKeyOnEdt(Component focusOwner) {
        if (focusOwner == null) return;
        EventQueue eq = BDToolkit.getEventQueue(focusOwner);
        if (eq == null) return;
        long ts = System.currentTimeMillis();
        eq.postEvent(new KeyEvent(focusOwner, KeyEvent.KEY_PRESSED, ts, 0, KeyEvent.VK_ENTER, KeyEvent.CHAR_UNDEFINED));
        eq.postEvent(new KeyEvent(focusOwner, KeyEvent.KEY_RELEASED, ts + 15L, 0, KeyEvent.VK_ENTER, KeyEvent.CHAR_UNDEFINED));
    }

    private static final boolean MOUSE_DEBUG = (System.getenv("BDMS_MOUSE_DEBUG") != null);

    private static boolean dispatchRadiusMouseAsync(
        final EventQueue eq,
        final Component focusOwner,
        final BDRootWindow root,
        final int mx,
        final int my,
        final boolean activate
    ) {
        if (eq == null) return false;
        try {
            eq.postEvent(new InvocationEvent(Toolkit.getDefaultToolkit(), new Runnable() {
                public void run() {
                    try {
                        RadiusCandidate hit = findRadiusHit(focusOwner, root, mx, my);
                        if (MOUSE_DEBUG) {
                            System.err.println("[BDMS_MOUSE] radius (" + mx + "," + my + ") activate=" + activate
                                + " fo=" + (focusOwner != null ? focusOwner.getClass().getName() : "null")
                                + " hit=" + (hit != null ? (hit.widget.getClass().getName() + " area=" + hit.area) : "null"));
                            System.err.flush();
                        }
                        if (hit == null) return;
                        // 按从外到内顺序执行整条聚焦链（Presentation -> 菜单栏/列表框 -> 具体按钮）
                        for (int si = 0; si < hit.focusChain.size(); si++) {
                            RadiusFocusStep step = (RadiusFocusStep) hit.focusChain.get(si);
                            step.method.invoke(step.owner, new Object[] { step.target });
                        }
                        if (root != null) {
                            root.repaint();
                        }
                        if (activate) {
                            Component fo = KeyboardFocusManager.getCurrentKeyboardFocusManager().getGlobalFocusOwner();
                            if (fo == null) fo = focusOwner;
                            postEnterKeyOnEdt(fo);
                        }
                    } catch (Throwable t) {
                        if (MOUSE_DEBUG) t.printStackTrace();
                    }
                }
            }));
            return true;
        } catch (Throwable t) {
            return false;
        }
    }

    // ---- 鼠标事件主入口 ----

    public static boolean postMouseEvent(int x, int y) {
        BDRootWindow root = null;
        try {
            root = GUIManager.getInstance();
        } catch (Throwable t) {
        }
        int[] mapped = mapToRootCoords(x, y, root);
        mouseX = mapped[0];
        mouseY = mapped[1];
        lastMovedX = mouseX;
        lastMovedY = mouseY;
        if (MOUSE_DEBUG) {
            System.err.println("[BDMS_MOUSE] move raw=(" + x + "," + y + ") -> root=(" + mouseX + "," + mouseY
                + ") rootSz=" + (root != null ? (root.getWidth() + "x" + root.getHeight()) : "null"));
        }
        return postMouseEventImpl(MouseEvent.MOUSE_MOVED, 0);
    }

    public static boolean postMouseEvent(int id) {
        if (id == MouseEvent.MOUSE_PRESSED) {
            // 点击前若未发送过当前位置移动事件，先补发一次 MOUSE_MOVED 确保按钮进入 hover 选中态
            if (lastMovedX != mouseX || lastMovedY != mouseY) {
                lastMovedX = mouseX;
                lastMovedY = mouseY;
                postMouseEventImpl(MouseEvent.MOUSE_MOVED, 0);
            }
            mouseMask = MouseEvent.BUTTON1_MASK;
            pendingClick = true;
            deferredClick = false;
            return postMouseEventImpl(MouseEvent.MOUSE_PRESSED, MouseEvent.BUTTON1);
        }

        if (id == MouseEvent.MOUSE_CLICKED) {
            // 拦截 Libbluray.class 在 RELEASED 之前错序发出的 CLICKED，延后至 RELEASED 之后按标准顺序派发
            if (pendingClick) {
                deferredClick = true;
                return true;
            }
            return postMouseEventImpl(MouseEvent.MOUSE_CLICKED, MouseEvent.BUTTON1);
        }

        if (id == MouseEvent.MOUSE_RELEASED) {
            boolean res = postMouseEventImpl(MouseEvent.MOUSE_RELEASED, MouseEvent.BUTTON1);
            boolean shouldClick = deferredClick || pendingClick;
            mouseMask = 0;
            pendingClick = false;
            deferredClick = false;
            if (shouldClick) {
                postMouseEventImpl(MouseEvent.MOUSE_CLICKED, MouseEvent.BUTTON1);
            }
            return res;
        }

        return postMouseEventImpl(id, MouseEvent.BUTTON1);
    }

    private static boolean postMouseEventImpl(int id, int button) {
        BDRootWindow root = null;
        try {
            root = GUIManager.getInstance();
        } catch (Throwable t) {
        }

        Component focusOwner = KeyboardFocusManager.getCurrentKeyboardFocusManager().getGlobalFocusOwner();
        Component target = null;
        if (root != null) {
            target = findMouseTarget(root, mouseX, mouseY);
        }
        if (target == null) {
            target = focusOwner;
        }
        if (target == null && root != null) {
            target = root;
        }

        if (target == null) {
            return false;
        }

        EventQueue eq = BDToolkit.getEventQueue(target);
        if (eq == null && focusOwner != null) {
            eq = BDToolkit.getEventQueue(focusOwner);
            if (eq != null) {
                target = focusOwner;
            }
        }
        if (eq == null) {
            return false;
        }

        long timestamp = System.currentTimeMillis();

        // 跨组件移动时补发标准 MOUSE_EXITED / MOUSE_ENTERED
        if (id == MouseEvent.MOUSE_MOVED && target != lastHoverTarget) {
            Component prev = lastHoverTarget;
            lastHoverTarget = target;
            if (prev != null && hasMouseListeners(prev)) {
                EventQueue prevEq = BDToolkit.getEventQueue(prev);
                if (prevEq != null) {
                    int[] pl = (root != null) ? toLocalCoords(prev, root, mouseX, mouseY) : new int[] { mouseX, mouseY };
                    prevEq.postEvent(new MouseEvent(prev, MouseEvent.MOUSE_EXITED, timestamp, mouseMask, pl[0], pl[1], 0, false, 0));
                }
            }
            if (hasMouseListeners(target)) {
                int[] tl = (root != null) ? toLocalCoords(target, root, mouseX, mouseY) : new int[] { mouseX, mouseY };
                eq.postEvent(new MouseEvent(target, MouseEvent.MOUSE_ENTERED, timestamp, mouseMask, tl[0], tl[1], 0, false, 0));
            }
        }

        // 1) 目标具有显式 MouseListener / MouseMotionListener（含 GRIN）
        if (hasMouseListeners(target)) {
            ensureGrinMouseRects(target);
            int[] local = (root != null) ? toLocalCoords(target, root, mouseX, mouseY) : new int[] { mouseX, mouseY };
            try {
                int clickCount = (id == MouseEvent.MOUSE_CLICKED) ? 1 : 0;
                eq.postEvent(new MouseEvent(target, id, timestamp, mouseMask, local[0], local[1], clickCount, false, button));
                return true;
            } catch (Exception e) {
                logger.error("postMouseEvent failed: " + e);
            }
            return false;
        }

        // 2) 目标为标准 HAVi 可交互控件（无 MouseListener）
        if (isHaviInteractive(target)) {
            final Component haviComp = target;
            final boolean isClick = (id == MouseEvent.MOUSE_CLICKED);
            if (id == MouseEvent.MOUSE_MOVED || isClick) {
                eq.postEvent(new InvocationEvent(Toolkit.getDefaultToolkit(), new Runnable() {
                    public void run() {
                        try {
                            if (haviComp.isVisible() && haviComp.isEnabled()) {
                                haviComp.requestFocus();
                                if (isClick) {
                                    postEnterKeyOnEdt(haviComp);
                                }
                            }
                        } catch (Throwable t) {
                        }
                    }
                }));
            }
            return true;
        }

        // 3) 无显式 MouseListener（如 Universal Radius 等纯遥控器型 BD-J 框架）：
        //    异步通过通用反射桥接实现悬停聚焦高亮 + 左键单击激活，同时仍向下兼容投递标准 MouseEvent
        if (id == MouseEvent.MOUSE_MOVED) {
            dispatchRadiusMouseAsync(eq, focusOwner, root, mouseX, mouseY, false);
        } else if (id == MouseEvent.MOUSE_CLICKED) {
            dispatchRadiusMouseAsync(eq, focusOwner, root, mouseX, mouseY, true);
        }

        int[] local = (root != null) ? toLocalCoords(target, root, mouseX, mouseY) : new int[] { mouseX, mouseY };
        try {
            int clickCount = (id == MouseEvent.MOUSE_CLICKED) ? 1 : 0;
            eq.postEvent(new MouseEvent(target, id, timestamp, mouseMask, local[0], local[1], clickCount, false, button));
            return true;
        } catch (Exception e) {
            logger.error("postMouseEvent failed: " + e);
        }
        return false;
    }

    public static boolean postKeyEvent(int id, int modifiers, int keyCode) {
        Component focusOwner = KeyboardFocusManager.getCurrentKeyboardFocusManager().getGlobalFocusOwner();
        if (focusOwner != null) {
            long timestamp = System.currentTimeMillis();
            KeyEvent event;
            try {
                if (id == KeyEvent.KEY_TYPED) {
                    event = new KeyEvent(focusOwner, id, timestamp, modifiers, KeyEvent.VK_UNDEFINED, (char) keyCode);
                } else {
                    event = new KeyEvent(focusOwner, id, timestamp, modifiers, keyCode, KeyEvent.CHAR_UNDEFINED);
                }
                EventQueue eq = BDToolkit.getEventQueue(focusOwner);
                if (eq != null) {
                    eq.postEvent(event);
                    return true;
                }
            } catch (Exception e) {
                logger.error("postKeyEvent failed: " + e);
            }
        } else {
            logger.error("KEY event dropped (no focus owner)");
        }
        return false;
    }

    private static final Logger logger = Logger.getLogger(BDJHelper.class.getName());
}
