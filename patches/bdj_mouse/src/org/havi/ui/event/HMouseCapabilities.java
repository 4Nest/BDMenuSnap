package org.havi.ui.event;

/**
 * 声明 BD-J 运行时支持鼠标输入设备，避免遵循 HAVi 规范探测鼠标能力的商业原盘主动关闭鼠标监听。
 */
public class HMouseCapabilities {
    protected HMouseCapabilities() {
    }

    public static boolean getInputDeviceSupported() {
        return true;
    }
}
