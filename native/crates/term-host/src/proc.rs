//! Process names, for a session's foreground process ("zsh", "nvim").

/// The short name of `pid`; empty when it can't be read.
pub fn name(pid: libc::pid_t) -> String {
    imp(pid).unwrap_or_default()
}

#[cfg(target_os = "macos")]
fn imp(pid: libc::pid_t) -> Option<String> {
    let mut buf = [0u8; 256];
    let n = unsafe { libc::proc_name(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    (n > 0).then(|| String::from_utf8_lossy(&buf[..n as usize]).trim_start_matches('-').to_string())
}

#[cfg(target_os = "linux")]
fn imp(pid: libc::pid_t) -> Option<String> {
    let s = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    Some(s.trim().trim_start_matches('-').to_string())
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn imp(_: libc::pid_t) -> Option<String> {
    None
}

/// The working directory of `pid`; None when it can't be read.
pub fn cwd(pid: libc::pid_t) -> Option<String> {
    cwd_imp(pid)
}

#[cfg(target_os = "macos")]
fn cwd_imp(pid: libc::pid_t) -> Option<String> {
    let mut info: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as i32;
    let n = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDVNODEPATHINFO, 0, (&mut info as *mut libc::proc_vnodepathinfo).cast(), size) };
    if n != size {
        return None;
    }
    let raw = unsafe { std::ffi::CStr::from_ptr(info.pvi_cdir.vip_path.as_ptr().cast()) };
    Some(raw.to_string_lossy().into_owned()).filter(|s| !s.is_empty())
}

#[cfg(target_os = "linux")]
fn cwd_imp(pid: libc::pid_t) -> Option<String> {
    std::fs::read_link(format!("/proc/{pid}/cwd")).ok().map(|p| p.to_string_lossy().into_owned())
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn cwd_imp(_: libc::pid_t) -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    #[test]
    fn names_this_process() {
        let me = super::name(std::process::id() as libc::pid_t);
        assert!(me.starts_with("relay_term_host") || me.starts_with("relay-term-host"), "{me}");
    }

    #[test]
    fn reads_this_process_directory() {
        let here = std::env::current_dir().unwrap().canonicalize().unwrap();
        let got = super::cwd(std::process::id() as libc::pid_t).unwrap();
        assert_eq!(std::path::Path::new(&got).canonicalize().unwrap(), here);
    }
}
