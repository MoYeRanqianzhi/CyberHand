//! A named temporary file must already be private when its first handle
//! opens, including when the configured home inherits a shared directory ACL.
use std::{
    fs::File,
    io,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::{GENERIC_WRITE, INVALID_HANDLE_VALUE, LocalFree},
    Security::{
        Authorization::{GetSecurityInfo, SE_FILE_OBJECT},
        *,
    },
    Storage::FileSystem::*,
    System::{
        SystemServices::{ACCESS_ALLOWED_ACE_TYPE, SECURITY_DESCRIPTOR_REVISION},
        Threading::{GetCurrentProcess, OpenProcessToken},
    },
};

fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

// TOKEN_USER points into the caller-owned buffer. Borrow the SID only
// during the closure so moving a self-referential buffer is impossible.
fn with_user<T>(action: impl FnOnce(PSID) -> io::Result<T>) -> io::Result<T> {
    let mut token = null_mut();
    let mut buf = [0usize; 64];
    let mut len = 0;
    // SAFETY: the aligned buffer fits TOKEN_USER and a maximum-length SID.
    // GetTokenInformation verifies its byte size before filling the buffer.
    unsafe {
        check(OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY,
            &mut token,
        ))?;
        let _token = OwnedHandle::from_raw_handle(token);
        check(GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr().cast(),
            size_of_val(&buf) as u32,
            &mut len,
        ))?;
        action((*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid)
    }
}

pub(super) fn create(path: &Path) -> io::Result<File> {
    let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    if name[..name.len() - 1].contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    with_user(|user| {
        let mut storage = [0u32; 64];
        let acl = storage.as_mut_ptr().cast();
        let mut descriptor = SECURITY_DESCRIPTOR::default();
        let sd = (&raw mut descriptor).cast();
        // SAFETY: the absolute descriptor, SID and aligned ACL remain live
        // through CreateFileW. The new file owns a copy of the descriptor.
        unsafe {
            check(InitializeAcl(
                acl,
                size_of_val(&storage) as u32,
                ACL_REVISION,
            ))?;
            check(AddAccessAllowedAce(
                acl,
                ACL_REVISION,
                FILE_ALL_ACCESS,
                user,
            ))?;
            check(InitializeSecurityDescriptor(
                sd,
                SECURITY_DESCRIPTOR_REVISION,
            ))?;
            check(SetSecurityDescriptorOwner(sd, user, 0))?;
            check(SetSecurityDescriptorDacl(sd, 1, acl, 0))?;
            check(SetSecurityDescriptorControl(
                sd,
                SE_DACL_PROTECTED,
                SE_DACL_PROTECTED,
            ))?;
            let attrs = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd,
                bInheritHandle: 0,
            };
            let handle = CreateFileW(
                name.as_ptr(),
                GENERIC_WRITE | READ_CONTROL,
                FILE_SHARE_DELETE,
                &attrs,
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            );
            if handle == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            Ok(File::from_raw_handle(handle))
        }
    })
}

pub(super) fn verify(file: &File) -> io::Result<()> {
    with_user(|user| {
        let mut descriptor = null_mut();
        let mut owner = null_mut();
        let mut acl = null_mut();
        let mut ace = null_mut();
        // SAFETY: GetSecurityInfo returns one allocation backing all three
        // pointers. Check the ACE discriminant before accessing its SID.
        unsafe {
            let status = GetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | OWNER_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                &mut acl,
                null_mut(),
                &mut descriptor,
            );
            if status != 0 {
                return Err(io::Error::from_raw_os_error(status as i32));
            }
            let private = !owner.is_null()
                && EqualSid(user, owner) != 0
                && !acl.is_null()
                && (*acl).AceCount == 1
                && GetAce(acl, 0, &mut ace) != 0
                && u32::from((*ace.cast::<ACE_HEADER>()).AceType) == ACCESS_ALLOWED_ACE_TYPE
                && EqualSid(
                    user,
                    (&raw mut (*ace.cast::<ACCESS_ALLOWED_ACE>()).SidStart).cast(),
                ) != 0;
            LocalFree(descriptor);
            if private {
                Ok(())
            } else {
                Err(io::ErrorKind::PermissionDenied.into())
            }
        }
    })
}
