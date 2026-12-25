//! 本可执行文件中唯一调用 Win32 API 的模块。
#![allow(unsafe_code)]

use std::io;
use std::iter;
use std::ptr;

use windows_sys::Win32::Foundation::{
    CloseHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, EVENT_MODIFY_STATE, OpenEventW, SetEvent, WaitForSingleObject,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};

/// 虚拟键当前是否按下（组合键捕获用；只读取状态，不拦截按键）。
pub fn key_down(vk: u16) -> bool {
    // SAFETY: GetAsyncKeyState 没有指针参数，任何虚拟键码都是合法输入；最高位表示当前按下。
    let state = unsafe { GetAsyncKeyState(i32::from(vk)) };
    state < 0
}

/// 标准输出不可用时（Release 构建为 windows 子系统、由控制台直接启动）附着到父进程的控制台。
/// 父进程没有控制台时什么也不做。
pub fn attach_parent_console() {
    // SAFETY: GetStdHandle 只读取进程参数块中的句柄值，没有指针参数。
    let handle = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
    if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
        return;
    }
    // SAFETY: AttachConsole 没有指针参数；失败（父进程无控制台或已附着）时返回 0，按设计忽略。
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}

/// 显示一个只有“确定”按钮的错误对话框，阻塞到用户关闭。
pub fn error_box(caption: &str, text: &str) {
    let caption = to_wide(caption);
    let text = to_wide(text);
    // SAFETY: 两个指针都指向本函数持有的、以 NUL 结尾的 UTF-16 缓冲区，调用期间有效；
    // 父窗口为空表示无所有者。
    unsafe {
        MessageBoxW(
            ptr::null_mut(),
            text.as_ptr(),
            caption.as_ptr(),
            MB_OK | MB_ICONERROR,
        )
    };
}

/// 命名的自动复位事件，丢弃时关闭句柄。
pub struct NamedEvent(HANDLE);

impl NamedEvent {
    /// 创建（或打开已存在的）同名事件，并具有等待与置位权限。
    pub fn create(name: &str) -> io::Result<Self> {
        let name = to_wide(name);
        // SAFETY: 安全属性为空表示默认安全描述符；名称指向以 NUL 结尾的 UTF-16 缓冲区，
        // 调用期间有效。bManualReset = 0 为自动复位，bInitialState = 0 为未置位。
        let handle = unsafe { CreateEventW(ptr::null(), 0, 0, name.as_ptr()) };
        Self::checked(handle)
    }

    /// 打开已存在的同名事件，只申请置位权限。
    pub fn open(name: &str) -> io::Result<Self> {
        let name = to_wide(name);
        // SAFETY: 名称指向以 NUL 结尾的 UTF-16 缓冲区，调用期间有效；句柄不可继承。
        let handle = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr()) };
        Self::checked(handle)
    }

    fn checked(handle: HANDLE) -> io::Result<Self> {
        if handle.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(handle))
        }
    }

    /// 置位事件。
    pub fn set(&self) -> io::Result<()> {
        // SAFETY: self.0 是本对象持有的有效事件句柄，在 Drop 之前不会关闭。
        let ok = unsafe { SetEvent(self.0) };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    /// 最多等待 `timeout_ms` 毫秒；事件被置位时返回 `true`，超时返回 `false`。
    pub fn wait(&self, timeout_ms: u32) -> io::Result<bool> {
        // SAFETY: self.0 是本对象持有的有效事件句柄，在 Drop 之前不会关闭。
        let result = unsafe { WaitForSingleObject(self.0, timeout_ms) };
        match result {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            WAIT_FAILED => Err(io::Error::last_os_error()),
            other => Err(io::Error::other(format!(
                "等待事件返回了意外的结果 0x{other:08X}"
            ))),
        }
    }
}

impl Drop for NamedEvent {
    fn drop(&mut self) {
        // SAFETY: self.0 是本对象独占持有的有效句柄，只在这里关闭一次。
        unsafe { CloseHandle(self.0) };
    }
}

fn to_wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_event_roundtrip() {
        let name = format!("Local\\deskrawl_auto-test-{}", std::process::id());
        let owner = NamedEvent::create(&name).unwrap();
        assert!(!owner.wait(0).unwrap());
        NamedEvent::open(&name).unwrap().set().unwrap();
        assert!(owner.wait(1000).unwrap());
        assert!(!owner.wait(0).unwrap(), "自动复位事件只触发一次");
    }

    #[test]
    fn open_missing_event_fails() {
        let name = format!("Local\\deskrawl_auto-missing-{}", std::process::id());
        assert!(NamedEvent::open(&name).is_err());
    }
}
