use anyhow::{Result, ensure};
use std::{fs, io, os::windows::fs::MetadataExt, path::Path, ptr};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::{Authorization::*, *},
    Storage::FileSystem::*,
    System::{SystemServices::FILE_PERSISTENT_ACLS, WindowsProgramming::DRIVE_FIXED},
};
use zeta_installer::{
    is_install_folder,
    windows::{installed_dir, wide},
};

// Do not inherit an arbitrary custom parent's permissions. Administrators own
// the directory even when the installing user's account is an administrator.
const PROGRAM: &str = "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)";

fn protected_directory(path: &Path, sddl: &str) -> Result<()> {
    // Create with its final ACL. Never change the owner or permissions of an
    // existing folder selected by the user.
    unsafe {
        let mut descriptor = ptr::null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide(sddl).as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            ptr::null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error().into());
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let ok = CreateDirectoryW(wide(path).as_ptr(), &attributes);
        let error = io::Error::last_os_error();
        LocalFree(descriptor);
        if ok == 0 {
            return Err(error.into());
        }
    }
    Ok(())
}

fn real_directory(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
        Ok(metadata) => {
            ensure!(
                metadata.is_dir() && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
            );
            Ok(true)
        }
    }
}

pub fn prepare(dir: &Path, sid: &str) -> Result<()> {
    ensure!(is_install_folder(dir.to_str().unwrap_or_default()));
    ensure!(
        sid.starts_with("S-1-")
            && sid[4..]
                .split('-')
                .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
    );
    let previous = installed_dir();
    ensure!(previous.as_deref().is_none_or(|path| path == dir));

    let mut ancestors: Vec<_> = dir.ancestors().collect();
    let drive = wide(ancestors.pop().unwrap());
    let mut flags = 0;
    unsafe {
        ensure!(GetDriveTypeW(drive.as_ptr()) == DRIVE_FIXED);
        ensure!(
            GetVolumeInformationW(
                drive.as_ptr(),
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                &mut flags,
                ptr::null_mut(),
                0
            ) != 0
        );
    }
    ensure!(flags & FILE_PERSISTENT_ACLS != 0);

    for path in ancestors.into_iter().rev() {
        if !real_directory(path)? {
            protected_directory(path, PROGRAM)?;
        } else if path == dir {
            ensure!(has_program_acl(path)?);
            if previous.is_some() {
                continue;
            }
            ensure!(zeta_installer::reusable_directory(dir)?);
        }
    }
    let assets = dir.join("assets");
    if !real_directory(&assets)? {
        protected_directory(&assets, PROGRAM)?;
    } else {
        ensure!(has_program_acl(&assets)?);
    }
    let user = assets.join(sid);
    if !real_directory(&user)? {
        // Modify descendants. The top directory itself cannot be replaced.
        protected_directory(
            &user,
            &format!(
                "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;0x1201bf;;;{sid})(A;OICIIO;0x1301bf;;;{sid})"
            ),
        )?;
    }
    Ok(())
}

fn has_program_acl(path: &Path) -> Result<bool> {
    unsafe {
        let mut descriptor = ptr::null_mut();
        let info = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
        let status = GetNamedSecurityInfoW(
            wide(path).as_ptr(),
            SE_FILE_OBJECT,
            info,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            &mut descriptor,
        );
        ensure!(status == 0);
        let mut text = ptr::null_mut();
        let mut n = 0;
        let ok = ConvertSecurityDescriptorToStringSecurityDescriptorW(
            descriptor,
            SDDL_REVISION_1,
            info,
            &mut text,
            &mut n,
        );
        LocalFree(descriptor);
        ensure!(ok != 0);
        let acl = String::from_utf16_lossy(std::slice::from_raw_parts(text, n as usize));
        LocalFree(text.cast());
        Ok(acl.trim_end_matches('\0').replace("FRFX", "0x1200a9") == PROGRAM)
    }
}
