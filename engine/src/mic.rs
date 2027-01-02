//! Is some app recording from the mic right now (Meet, Zoom, Teams...)? Then the phone should not ring.
//! yap-fc itself never opens the computer's mic. Anything that cannot be read counts as "not in use".

pub fn in_use() -> bool {
    imp::in_use()
}

#[cfg(windows)]
mod imp {
    use windows::Win32::Media::Audio::{eCapture, AudioSessionStateActive, IAudioSessionManager2, IMMDeviceEnumerator, MMDeviceEnumerator, DEVICE_STATE_ACTIVE};
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED};

    pub fn in_use() -> bool {
        unsafe {
            // fails if this thread already has COM in another mode, which works too: only undo our own
            let init = CoInitializeEx(None, COINIT_MULTITHREADED);
            let active = recording().unwrap_or(false);
            if init.is_ok() {
                CoUninitialize();
            }
            active
        }
    }

    /// Any active audio session on any microphone. An app muted on its own side usually keeps its session.
    unsafe fn recording() -> windows::core::Result<bool> {
        let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let devices = enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
        for d in 0..devices.GetCount()? {
            let manager: IAudioSessionManager2 = devices.Item(d)?.Activate(CLSCTX_ALL, None)?;
            let sessions = manager.GetSessionEnumerator()?;
            for i in 0..sessions.GetCount()? {
                if sessions.GetSession(i)?.GetState()? == AudioSessionStateActive {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::c_void;

    #[repr(C)]
    struct Address {
        selector: u32,
        scope: u32,
        element: u32,
    }

    #[link(name = "CoreAudio", kind = "framework")]
    extern "C" {
        fn AudioObjectGetPropertyData(id: u32, address: *const Address, qualifier_size: u32, qualifier: *const c_void, size: *mut u32, data: *mut c_void) -> i32;
    }

    fn get(id: u32, selector: &[u8; 4]) -> Option<u32> {
        // scope "glob", element 0 (main)
        let address = Address { selector: u32::from_be_bytes(*selector), scope: u32::from_be_bytes(*b"glob"), element: 0 };
        let (mut value, mut size) = (0u32, 4u32);
        let status = unsafe { AudioObjectGetPropertyData(id, &address, 0, std::ptr::null(), &mut size, (&mut value as *mut u32).cast()) };
        (status == 0).then_some(value)
    }

    // shortcut: default input only, and a headset that is one device for both ways also reads as busy while playing.
    // Use the per-process input list (macOS 14.4+) if either bites.
    pub fn in_use() -> bool {
        // object 1 is the system; "dIn " = default input device, "gone" = running somewhere
        get(1, b"dIn ").and_then(|device| get(device, b"gone")).is_some_and(|running| running != 0)
    }
}

#[cfg(target_os = "linux")]
mod imp {
    /// One line per recording stream, on PulseAudio and PipeWire alike.
    pub fn in_use() -> bool {
        std::process::Command::new("pactl").args(["list", "short", "source-outputs"]).output().is_ok_and(|o| o.status.success() && !o.stdout.is_empty())
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
mod imp {
    pub fn in_use() -> bool {
        false
    }
}
