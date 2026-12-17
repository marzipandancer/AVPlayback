//! Keep the machine awake for as long as the app runs: no display sleep, no
//! screensaver, no idle sleep. A playback machine holding a frame, paused or
//! at black for twenty minutes must not blank the program screen.

#[cfg(target_os = "macos")]
pub fn keep_awake() {
    // `caffeinate` ships with macOS. -d display, -i idle sleep, -m disk,
    // -s system (on AC power); -w ties it to this process, so it ends when
    // the app does.
    let pid = std::process::id().to_string();
    match std::process::Command::new("/usr/bin/caffeinate")
        .args(["-d", "-i", "-m", "-s", "-w", &pid])
        .spawn()
    {
        Ok(_) => crate::log::line("power", "keep-awake on (caffeinate)"),
        Err(e) => crate::log::line("power", &format!("keep-awake failed: {e}")),
    }
}

#[cfg(target_os = "windows")]
pub fn keep_awake() {
    #[link(name = "kernel32")]
    extern "system" {
        fn SetThreadExecutionState(flags: u32) -> u32;
    }
    const ES_CONTINUOUS: u32 = 0x8000_0000;
    const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;
    const ES_DISPLAY_REQUIRED: u32 = 0x0000_0002;
    // The request belongs to the thread that made it, so park one for the
    // life of the app.
    let _ = std::thread::Builder::new().name("keep-awake".into()).spawn(|| {
        let prev = unsafe {
            SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED)
        };
        crate::log::line(
            "power",
            if prev == 0 { "keep-awake failed" } else { "keep-awake on" },
        );
        loop {
            std::thread::park();
        }
    });
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn keep_awake() {
    // Linux: `systemd-inhibit` holds the same kind of request for as long
    // as its child runs; `sleep infinity` is that child.
    let spawned = std::process::Command::new("systemd-inhibit")
        .args([
            "--what=idle:sleep",
            "--who=AVPlayback",
            "--why=Playback machine",
            "sleep",
            "infinity",
        ])
        .spawn();
    crate::log::line(
        "power",
        if spawned.is_ok() { "keep-awake on (systemd-inhibit)" } else { "keep-awake unavailable" },
    );
}
