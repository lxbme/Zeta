//! COM exports and the Simplified Chinese keyboard profile. Registration
//! deliberately leaves the user's default input method alone.
use std::{
    ffi::c_void,
    sync::atomic::{AtomicUsize, Ordering::SeqCst},
};
use windows::{
    Win32::{
        Foundation::*,
        System::{Com::*, LibraryLoader::*, Registry::*},
        UI::TextServices::*,
    },
    core::*,
};

const CLSID: GUID = GUID::from_u128(0xc7467881_c6b9_4a50_93a0_a6ee038782eb);
const PROFILE: GUID = GUID::from_u128(0x93e89f6d_3e93_4f10_9a3a_128ab3f1592f);
const ZH_CN: u16 = 0x0804;
const CATEGORIES: &[GUID] = &[
    GUID_TFCAT_TIP_KEYBOARD,
    GUID_TFCAT_TIPCAP_IMMERSIVESUPPORT,
    GUID_TFCAT_TIPCAP_SYSTRAYSUPPORT,
];
static LOCKS: AtomicUsize = AtomicUsize::new(0);

pub struct Lifetime(());
impl Default for Lifetime {
    fn default() -> Self {
        LOCKS.fetch_add(1, SeqCst);
        Self(())
    }
}
impl Drop for Lifetime {
    fn drop(&mut self) {
        LOCKS.fetch_sub(1, SeqCst);
    }
}

#[implement(IClassFactory)]
struct Factory(Lifetime);
impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<IUnknown>,
        iid: *const GUID,
        out: *mut *mut c_void,
    ) -> Result<()> {
        if out.is_null() || iid.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe {
            *out = std::ptr::null_mut();
        }
        if !outer.is_null() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        let tip: ITfTextInputProcessorEx = crate::service::Service::default().into();
        unsafe { tip.query(iid, out).ok() }
    }
    fn LockServer(&self, lock: BOOL) -> Result<()> {
        if lock.as_bool() {
            LOCKS.fetch_add(1, SeqCst);
        } else {
            LOCKS.fetch_sub(1, SeqCst);
        }
        Ok(())
    }
}

#[unsafe(no_mangle)]
unsafe extern "system" fn DllGetClassObject(
    class: *const GUID,
    iid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() || class.is_null() || iid.is_null() {
        return E_POINTER;
    }
    unsafe {
        *out = std::ptr::null_mut();
        if *class != CLSID {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        let factory: IClassFactory = Factory(Lifetime::default()).into();
        factory.query(iid, out)
    }
}

#[unsafe(no_mangle)]
extern "system" fn DllCanUnloadNow() -> HRESULT {
    if LOCKS.load(SeqCst) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub fn module() -> Result<HMODULE> {
    let mut module = HMODULE::default();
    unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(DllCanUnloadNow as *const u16),
            &mut module,
        )?;
    }
    Ok(module)
}

fn register(install: bool) -> Result<()> {
    let cls = format!(r"SOFTWARE\Classes\CLSID\{{{:?}}}", CLSID);
    let path = HSTRING::from(format!(r"{cls}\InprocServer32"));
    unsafe {
        let profiles: ITfInputProcessorProfiles =
            CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER)?;
        let categories: ITfCategoryMgr =
            CoCreateInstance(&CLSID_TF_CategoryMgr, None, CLSCTX_INPROC_SERVER)?;
        if !install {
            for category in CATEGORIES {
                let _ = categories.UnregisterCategory(&CLSID, category, &CLSID);
            }
            let _ = profiles.RemoveLanguageProfile(&CLSID, ZH_CN, &PROFILE);
            let result = profiles.Unregister(&CLSID);
            let status = RegDeleteTreeW(HKEY_LOCAL_MACHINE, &HSTRING::from(cls));
            if status != ERROR_FILE_NOT_FOUND {
                status.ok()?;
            }
            return result;
        }
        let mut file = vec![0u16; 32768];
        let n = GetModuleFileNameW(Some(module()?), &mut file) as usize;
        if n == 0 || n >= file.len() {
            return Err(Error::from_thread());
        }
        let write = |name: PCWSTR, data: &[u16]| {
            RegSetKeyValueW(
                HKEY_LOCAL_MACHINE,
                &path,
                name,
                REG_SZ.0,
                Some(data.as_ptr().cast()),
                std::mem::size_of_val(data) as u32,
            )
            .ok()
        };
        write(PCWSTR::null(), &file[..=n])?;
        write(
            w!("ThreadingModel"),
            &"Apartment\0".encode_utf16().collect::<Vec<_>>(),
        )?;
        profiles.Register(&CLSID)?;
        // TSF also reads the strings as NUL-terminated when storing the profile.
        // Keep the terminators in the backing storage, outside both slice lengths.
        profiles.AddLanguageProfile(
            &CLSID,
            ZH_CN,
            &PROFILE,
            w!("Zeta").as_wide(),
            &file[..n],
            0,
        )?;
        for category in CATEGORIES {
            categories.RegisterCategory(&CLSID, category, &CLSID)?;
        }
        profiles.EnableLanguageProfileByDefault(&CLSID, ZH_CN, &PROFILE, true)?;
        profiles.EnableLanguageProfile(&CLSID, ZH_CN, &PROFILE, true)
    }
}

#[unsafe(no_mangle)]
extern "system" fn DllRegisterServer() -> HRESULT {
    // A failed re-registration must not delete the existing profile.
    register(true).into()
}
#[unsafe(no_mangle)]
extern "system" fn DllUnregisterServer() -> HRESULT {
    register(false).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn factory_retains_the_module_until_the_last_interface_is_released() -> Result<()> {
        unsafe {
            let mut raw = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&PROFILE, &IClassFactory::IID, &mut raw),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(raw.is_null());
            DllGetClassObject(&CLSID, &IClassFactory::IID, &mut raw).ok()?;
            let factory = IClassFactory::from_raw(raw);
            let service: ITfTextInputProcessorEx = factory.CreateInstance(None)?;
            drop(factory);
            let sink = service.cast::<ITfKeyEventSink>()?;
            drop(service);
            assert_eq!(DllCanUnloadNow(), S_FALSE);
            drop(sink);
            assert_eq!(DllCanUnloadNow(), S_OK);
            Ok(())
        }
    }
}
