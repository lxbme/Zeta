//! In a transitory TSF context the range contains only the IME composition.
//! For a standard Win32 Edit, query the real line and selection instead.
use windows::{
    Win32::{
        Foundation::*,
        UI::{Controls::*, Input::KeyboardAndMouse::GetFocus, WindowsAndMessaging::*},
    },
    core::*,
};

#[derive(Clone, Copy)]
pub struct Classic(HWND);
impl Classic {
    pub fn focused() -> Option<Self> {
        unsafe {
            let hwnd = GetFocus();
            let mut name = [0; 32];
            let len = GetClassNameW(hwnd, &mut name);
            if len != 4
                || !String::from_utf16_lossy(&name[..4]).eq_ignore_ascii_case("Edit")
                || !IsWindowUnicode(hwnd).as_bool()
            {
                return None;
            }
            Some(Self(hwnd))
        }
    }

    fn send(self, msg: u32, w: usize, l: isize) -> isize {
        unsafe { SendMessageW(self.0, msg, Some(WPARAM(w)), Some(LPARAM(l))).0 }
    }

    fn cursor(self) -> Result<u32> {
        if unsafe { GetFocus() } != self.0
            || self.send(EM_GETPASSWORDCHAR, 0, 0) != 0
            || unsafe { GetWindowLongW(self.0, GWL_STYLE) } & (ES_PASSWORD | ES_READONLY) != 0
        {
            return Err(E_ACCESSDENIED.into());
        }
        let mut start = 0u32;
        let mut end = 0u32;
        self.send(
            EM_GETSEL,
            (&raw mut start) as usize,
            (&raw mut end) as isize,
        );
        if start != end {
            return Err(E_FAIL.into());
        }
        Ok(start)
    }

    pub fn prefix(self) -> Result<String> {
        let cursor = self.cursor()? as usize;
        let line = self.send(EM_LINEFROMCHAR, cursor, 0);
        let start = self.send(EM_LINEINDEX, line as usize, 0);
        let count = cursor
            .checked_sub(start as usize)
            .filter(|&v| v <= u16::MAX as usize)
            .ok_or(E_FAIL)?;
        if count == 0 {
            return Ok(String::new());
        }
        let mut data = vec![0u16; count];
        data[0] = count as u16;
        if self.send(EM_GETLINE, line as usize, data.as_mut_ptr() as isize) != count as isize {
            return Err(E_FAIL.into());
        }
        crate::text::decode_prefix(&data[count.saturating_sub(512)..])
    }

    pub fn replace(self, before: &str, count: usize, replacement: &str) -> Result<()> {
        if self.prefix()? != before || replacement.contains('\0') {
            return Err(E_FAIL.into());
        }
        let end = self.cursor()?;
        let units = crate::text::suffix(before, count)?.encode_utf16().count();
        let start = end.checked_sub(units as u32).ok_or(E_FAIL)?;
        let data: Vec<u16> = replacement.encode_utf16().chain([0]).collect();
        if count != 0 {
            self.send(EM_SETSEL, start as usize, end as isize);
        }
        self.send(EM_REPLACESEL, 1, data.as_ptr() as isize);
        Ok(())
    }
}
