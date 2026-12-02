//! Keeps the OS from slowing us down while the user works in another window.
//!
//! Windows 11 puts background processes in "efficiency mode" (low clock, E-cores) and coarsens
//! their timers; macOS naps background apps (App Nap) and coalesces their timers. A tray app is
//! background by definition, so without this speech ran 4-5x slower and 20 ms audio pacing can
//! stutter. `YAPFC_ALLOW_THROTTLE=1` skips the opt-out (for A/B timing).

/// Process-wide opt-out. Call once at startup of every binary that does speech or audio.
pub fn no_throttle() {
    if std::env::var_os("YAPFC_ALLOW_THROTTLE").is_none() {
        imp::no_throttle();
    }
}

/// Holds a 1 ms system timer while alive (Windows only; elsewhere timers are already fine).
/// Keep it for the length of a call: a 1 ms timer costs battery, so not for the whole day.
pub struct FastTimers;

pub fn fast_timers() -> FastTimers {
    imp::timer_begin();
    FastTimers
}

impl Drop for FastTimers {
    fn drop(&mut self) {
        imp::timer_end();
    }
}

#[cfg(windows)]
mod imp {
    #[repr(C)]
    struct State {
        version: u32,
        control_mask: u32,
        state_mask: u32,
    }
    extern "system" {
        fn GetCurrentProcess() -> isize;
        fn SetProcessInformation(process: isize, class: i32, info: *const State, size: u32) -> i32;
        fn SetPriorityClass(process: isize, class: u32) -> i32;
    }
    #[link(name = "winmm")]
    extern "system" {
        fn timeBeginPeriod(ms: u32) -> u32;
        fn timeEndPeriod(ms: u32) -> u32;
    }

    pub fn no_throttle() {
        // class 4 = ProcessPowerThrottling; state 0 = throttling off for the masked bits.
        // Two calls on purpose: the timer bit (0x4) only exists on Windows 11, and an unknown
        // bit makes the whole call fail, which would also lose the efficiency-mode opt-out.
        for mask in [0x1u32 /* EXECUTION_SPEED */, 0x4 /* IGNORE_TIMER_RESOLUTION */] {
            let s = State { version: 1, control_mask: mask, state_mask: 0 };
            unsafe { SetProcessInformation(GetCurrentProcess(), 4, &s, 12) };
        }
        // ABOVE_NORMAL (0x8000): at normal priority a background process fell to RTF 0.9-1.5 on
        // a busy box; above normal it holds 0.2 (measured), without the risk of HIGH.
        unsafe { SetPriorityClass(GetCurrentProcess(), 0x8000) };
    }
    pub fn timer_begin() {
        unsafe { timeBeginPeriod(1) };
    }
    pub fn timer_end() {
        unsafe { timeEndPeriod(1) };
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::{c_char, c_void};
    #[link(name = "objc")]
    extern "C" {
        fn objc_getClass(name: *const c_char) -> *mut c_void;
        fn sel_registerName(name: *const c_char) -> *mut c_void;
        fn objc_msgSend();
    }
    #[link(name = "Foundation", kind = "framework")]
    extern "C" {}

    type Id = *mut c_void;

    /// `[[NSProcessInfo processInfo] beginActivityWithOptions:... reason:...]`, retained for the
    /// life of the process. Options: user-initiated (idle system sleep still allowed) | latency
    /// critical (no timer coalescing). Not run-tested on a Mac yet.
    pub fn no_throttle() {
        unsafe {
            let send = objc_msgSend as *const ();
            let msg0: unsafe extern "C" fn(Id, Id) -> Id = std::mem::transmute(send);
            let msg_str: unsafe extern "C" fn(Id, Id, *const c_char) -> Id = std::mem::transmute(send);
            let msg_begin: unsafe extern "C" fn(Id, Id, u64, Id) -> Id = std::mem::transmute(send);
            let sel = |s: &std::ffi::CStr| sel_registerName(s.as_ptr());
            let info = msg0(objc_getClass(c"NSProcessInfo".as_ptr()), sel(c"processInfo"));
            let reason = msg_str(objc_getClass(c"NSString".as_ptr()), sel(c"stringWithUTF8String:"), c"yap-fc phone call".as_ptr());
            let opts: u64 = 0x00FF_FFFF | 0xFF_0000_0000;
            let token = msg_begin(info, sel(c"beginActivityWithOptions:reason:"), opts, reason);
            // the activity ends when the token is deallocated: keep it alive
            msg0(token, sel(c"retain"));
        }
    }
    pub fn timer_begin() {}
    pub fn timer_end() {}
}

#[cfg(target_os = "linux")]
mod imp {
    extern "C" {
        fn prctl(option: i32, ...) -> i32;
    }
    /// PR_SET_TIMERSLACK (29): wake-ups may be delayed by up to 1 ns instead of the default 50 us.
    pub fn no_throttle() {
        unsafe { prctl(29, 1u64) };
    }
    pub fn timer_begin() {}
    pub fn timer_end() {}
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
mod imp {
    pub fn no_throttle() {}
    pub fn timer_begin() {}
    pub fn timer_end() {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn mean_sleep_ms() -> f64 {
        let t = Instant::now();
        for _ in 0..50 {
            std::thread::sleep(Duration::from_millis(20));
        }
        t.elapsed().as_secs_f64() * 1000.0 / 50.0
    }

    #[test]
    fn guards_run_and_timers_stay_sane() {
        no_throttle();
        let before = mean_sleep_ms();
        let guard = fast_timers();
        let during = mean_sleep_ms();
        drop(guard);
        eprintln!("20 ms sleep averages {before:.1} ms without the guard, {during:.1} ms with it");
        assert!(during < 25.0, "a 20 ms sleep took {during:.1} ms even with fast timers");
    }
}
