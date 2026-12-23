//! Linux x86_64 parser confinement. Installed after dynamic loading, before input.
//! No filesystem opens, network creation, process creation or code execution.
use std::sync::atomic::{AtomicBool, Ordering};
static ACTIVE: AtomicBool = AtomicBool::new(false);
pub fn active() -> bool {
    ACTIVE.load(Ordering::Acquire)
}
pub fn is_confined() -> bool {
    active()
}
pub fn mode_label() -> &'static str {
    if is_confined() {
        "linux-seccomp"
    } else {
        "unconfined"
    }
}
pub fn worker_mode_label() -> &'static str {
    if supported() {
        "linux-seccomp"
    } else {
        "unconfined"
    }
}
pub fn supported() -> bool {
    cfg!(all(target_os = "linux", target_arch = "x86_64"))
}
pub fn enter() -> std::io::Result<()> {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    unsafe {
        // Only stdin/stdout/stderr are capabilities of this pure worker.
        if libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, 0u32) != 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut filters = vec![
            libc::sock_filter {
                code: 0x20,
                jt: 0,
                jf: 0,
                k: 4,
            },
            libc::sock_filter {
                code: 0x15,
                jt: 1,
                jf: 0,
                k: 0xc000003e,
            },
            libc::sock_filter {
                code: 0x06,
                jt: 0,
                jf: 0,
                k: 0x80000000,
            },
            libc::sock_filter {
                code: 0x20,
                jt: 0,
                jf: 0,
                k: 0,
            },
        ];
        let allowed = [
            libc::SYS_read,
            libc::SYS_write,
            libc::SYS_readv,
            libc::SYS_writev,
            libc::SYS_close,
            libc::SYS_fstat,
            libc::SYS_lseek,
            libc::SYS_fcntl,
            libc::SYS_mmap,
            libc::SYS_munmap,
            libc::SYS_mremap,
            libc::SYS_mprotect,
            libc::SYS_madvise,
            libc::SYS_brk,
            libc::SYS_futex,
            libc::SYS_clock_gettime,
            libc::SYS_gettimeofday,
            libc::SYS_nanosleep,
            libc::SYS_clock_nanosleep,
            libc::SYS_rt_sigaction,
            libc::SYS_rt_sigprocmask,
            libc::SYS_rt_sigreturn,
            libc::SYS_sigaltstack,
            libc::SYS_getpid,
            libc::SYS_gettid,
            libc::SYS_getrandom,
            libc::SYS_sched_yield,
            libc::SYS_exit,
            libc::SYS_exit_group,
        ];
        // x32 syscall numbers must not bypass the x86_64 allow list.
        filters.push(libc::sock_filter {
            code: 0x35,
            jt: 0,
            jf: 1,
            k: 0x40000000,
        });
        filters.push(libc::sock_filter {
            code: 0x06,
            jt: 0,
            jf: 0,
            k: 0x80000000,
        });
        for call in allowed {
            filters.push(libc::sock_filter {
                code: 0x15,
                jt: 0,
                jf: 1,
                k: call as u32,
            });
            filters.push(libc::sock_filter {
                code: 0x06,
                jt: 0,
                jf: 0,
                k: 0x7fff0000,
            });
        }
        filters.push(libc::sock_filter {
            code: 0x06,
            jt: 0,
            jf: 0,
            k: 0x00050000 | libc::EPERM as u32,
        });
        let program = libc::sock_fprog {
            len: filters.len() as u16,
            filter: filters.as_mut_ptr(),
        };
        if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
            || libc::prctl(libc::PR_SET_SECCOMP, 2, &program) != 0
        {
            return Err(std::io::Error::last_os_error());
        }
        ACTIVE.store(true, Ordering::Release);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_label_matches_confinement_state() {
        let label = mode_label();
        assert!(!label.is_empty());
        if is_confined() {
            assert_eq!(label, "linux-seccomp");
        } else {
            assert_eq!(label, "unconfined");
        }
        let worker_label = worker_mode_label();
        assert!(!worker_label.is_empty());
        if supported() {
            assert_eq!(worker_label, "linux-seccomp");
        } else {
            assert_eq!(worker_label, "unconfined");
        }
    }
}
