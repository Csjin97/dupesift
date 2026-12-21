use dupesift_core::{Error, Result};
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

/// `dupesift` DB에 대한 단일 인스턴스 독점 잠금
/// 프로세스 실행 및 부트스트랩/유지보수 중 유지되며, Drop 시 자동으로 잠금이 해제된다.
#[derive(Debug)]
pub struct UpdateLock {
    path: PathBuf,
    file: File,
}

impl UpdateLock {
    /// `<db_path>.update.lock` 경로에 대해 비차단 독점 잠금을 획득한다.
    /// 이미 다른 프로세스가 잠금을 쥐고 있는 경우 `WouldBlock` 에러를 반환한다.
    pub fn acquire(db_path: &Path) -> Result<Self> {
        let lock_path = lock_path_for(db_path);
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(Error::Io)?;

        imp::lock_exclusive_nonblocking(&file).map_err(|e| {
            if e.kind() == io::ErrorKind::WouldBlock {
                Error::Busy(dupesift_core::BusyKind::InstanceLocked(
                    crate::redact::redact_fs_path(&lock_path),
                ))
            } else {
                Error::Io(e)
            }
        })?;

        Ok(Self {
            path: lock_path,
            file,
        })
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for UpdateLock {
    fn drop(&mut self) {
        let _ = imp::unlock(&self.file);
    }
}

/// DB 경로에 대응하는 lock 파일 경로를 반환한다.
#[must_use]
pub(crate) fn lock_path_for(db_path: &Path) -> PathBuf {
    let mut s = db_path.as_os_str().to_os_string();
    s.push(".update.lock");
    PathBuf::from(s)
}

#[cfg(windows)]
mod imp {
    use std::fs::File;
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{ERROR_LOCK_VIOLATION, GetLastError};
    use windows_sys::Win32::Storage::FileSystem::{
        LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx, UnlockFileEx,
    };
    use windows_sys::Win32::System::IO::OVERLAPPED;

    #[allow(unsafe_code)]
    pub fn lock_exclusive_nonblocking(file: &File) -> io::Result<()> {
        let handle = file.as_raw_handle().cast();
        // SAFETY: File이 유효하므로 핸들이 유효하다.
        // LOCKFILE_FAIL_IMMEDIATELY 플래그를 사용해 비차단 동기 잠금을 요청하며,
        // 스택에 할당된 zeroed OVERLAPPED 구조체는 호출 기간 동안 유효하다.
        let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
        let flags = LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY;

        let ok = unsafe { LockFileEx(handle, flags, 0, 1, 0, &raw mut overlapped) };
        if ok == 0 {
            let err = unsafe { GetLastError() };
            if err == ERROR_LOCK_VIOLATION {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "file is locked by another process",
                ));
            }
            return Err(io::Error::from_raw_os_error(err.cast_signed()));
        }
        Ok(())
    }

    #[allow(unsafe_code)]
    pub fn unlock(file: &File) -> io::Result<()> {
        let handle = file.as_raw_handle().cast();
        // SAFETY: File이 아직 유효하므로 핸들이 유효하다.
        // 스택에 할당된 zeroed OVERLAPPED 구조체는 호출 기간 동안 유효하다.
        let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };

        let ok = unsafe { UnlockFileEx(handle, 0, 1, 0, &raw mut overlapped) };
        if ok == 0 {
            let err = unsafe { GetLastError() };
            return Err(io::Error::from_raw_os_error(err.cast_signed()));
        }
        Ok(())
    }
}

#[cfg(unix)]
mod imp {
    use std::fs::File;
    use std::io;
    use std::os::unix::io::AsRawFd;

    #[allow(unsafe_code)]
    pub fn lock_exclusive_nonblocking(file: &File) -> io::Result<()> {
        let fd = file.as_raw_fd();
        // SAFETY: File이 유효하므로 fd가 열려 있는 파일 디스크립터다.
        // flock은 메모리 포인터를 역참조하지 않고 커널 테이블 잠금만 갱신한다.
        let ret = unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) };
        if ret != 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EWOULDBLOCK)
                || err.raw_os_error() == Some(libc::EAGAIN)
            {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "file is locked by another process",
                ));
            }
            return Err(err);
        }
        Ok(())
    }

    #[allow(unsafe_code)]
    pub fn unlock(file: &File) -> io::Result<()> {
        let fd = file.as_raw_fd();
        // SAFETY: File이 유효하므로 fd가 열려 있는 파일 디스크립터다.
        let ret = unsafe { libc::flock(fd, libc::LOCK_UN) };
        if ret != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exclusive_lock_prevents_second_acquire() {
        let temp = tempfile::tempdir().expect("tempdir");
        let db_path = temp.path().join("test.db");

        let lock1 = UpdateLock::acquire(&db_path).expect("first acquire should succeed");
        assert!(lock1.path().exists());

        let lock2_res = UpdateLock::acquire(&db_path);
        match lock2_res {
            Err(Error::Busy(msg)) => {
                let msg = msg.to_string();
                let raw_str = db_path.to_string_lossy();
                assert!(
                    !msg.contains(&*raw_str),
                    "lock error message must not contain raw database path: {msg}"
                );
            }
            other => panic!("expected Error::Busy on duplicate lock, got {other:?}"),
        }

        drop(lock1);

        let lock3 = UpdateLock::acquire(&db_path).expect("acquire should succeed after lock1 drop");
        drop(lock3);
    }
}
