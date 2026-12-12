#[cfg(unix)]
pub(super) fn create(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

#[cfg(windows)]
pub(super) use owner_only::create;

#[cfg(windows)]
mod owner_only {
    #![allow(
        unsafe_code,
        reason = "std cannot create a file with an access list, so this calls the Win32 API"
    )]

    use std::ffi::OsStr;
    use std::fs::File;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use std::path::Path;
    use std::ptr;

    use windows_sys::Win32::Foundation::{GENERIC_WRITE, INVALID_HANDLE_VALUE, LocalFree};
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
    use windows_sys::Win32::Storage::FileSystem::{CREATE_NEW, CreateFileW, FILE_ATTRIBUTE_NORMAL};

    pub(super) const OWNER_ONLY_FULL_ACCESS: &str = "D:P(A;;FA;;;OW)";

    pub fn create(path: &Path) -> io::Result<File> {
        let descriptor = Descriptor::parse(OWNER_ONLY_FULL_ACCESS)?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: u32::try_from(size_of::<SECURITY_ATTRIBUTES>()).map_err(io::Error::other)?,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: 0,
        };
        let path = wide(path.as_os_str());
        let handle = unsafe {
            CreateFileW(
                path.as_ptr(),
                GENERIC_WRITE,
                0,
                &raw const attributes,
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL,
                ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { File::from_raw_handle(handle) })
    }

    struct Descriptor(PSECURITY_DESCRIPTOR);

    impl Descriptor {
        fn parse(text: &str) -> io::Result<Descriptor> {
            let text = wide(OsStr::new(text));
            let mut descriptor = ptr::null_mut();
            let parsed = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    text.as_ptr(),
                    SDDL_REVISION_1,
                    &raw mut descriptor,
                    ptr::null_mut(),
                )
            };
            if parsed == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Descriptor(descriptor))
        }
    }

    impl Drop for Descriptor {
        fn drop(&mut self) {
            unsafe { LocalFree(self.0) };
        }
    }

    fn wide(text: &OsStr) -> Vec<u16> {
        text.encode_wide().chain(Some(0)).collect()
    }

    #[cfg(test)]
    pub(super) fn access_list(path: &Path) -> String {
        use windows_sys::Win32::Security::Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW, GetNamedSecurityInfoW,
            SE_FILE_OBJECT,
        };
        use windows_sys::Win32::Security::DACL_SECURITY_INFORMATION;

        let path = wide(path.as_os_str());
        let mut descriptor = ptr::null_mut();
        let read = unsafe {
            GetNamedSecurityInfoW(
                path.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                &raw mut descriptor,
            )
        };
        assert_eq!(read, 0, "reading the access list failed");
        let descriptor = Descriptor(descriptor);
        let mut text = ptr::null_mut();
        let mut length = 0;
        let converted = unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor.0,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION,
                &raw mut text,
                &raw mut length,
            )
        };
        assert_ne!(converted, 0, "{}", io::Error::last_os_error());
        let units = unsafe { std::slice::from_raw_parts(text, length as usize) };
        let access_list = String::from_utf16_lossy(units)
            .trim_end_matches('\0')
            .to_owned();
        unsafe { LocalFree(text.cast()) };
        access_list
    }
}

#[cfg(test)]
mod tests {
    use kratos_protocol::CLIENT_TOKEN_FILE;

    use super::super::auth::ClientToken;

    #[cfg(windows)]
    #[test]
    fn only_the_owner_can_open_the_client_token_on_windows() {
        let home = tempfile::tempdir().unwrap();
        ClientToken::issue(home.path()).unwrap();
        assert_eq!(
            super::owner_only::access_list(&home.path().join(CLIENT_TOKEN_FILE)),
            super::owner_only::OWNER_ONLY_FULL_ACCESS
        );
    }

    #[cfg(unix)]
    #[test]
    fn only_the_owner_can_open_the_client_token_on_unix() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        ClientToken::issue(home.path()).unwrap();
        let metadata = std::fs::metadata(home.path().join(CLIENT_TOKEN_FILE)).unwrap();
        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
    }
}
