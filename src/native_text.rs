//! A thread-bound RichEdit bridge. The editing HWND is also the rasterization engine.
//! No glyph order reversal and no second text layout are used for saved canvas text.
#![cfg(windows)]
#![allow(dead_code)] // Staged bridge; app integration is a separate task.
use crate::rich_text::{FormatRun, RichText, TextFormat};
use std::{cell::Cell, io, marker::PhantomData, ops::Range, ptr, rc::Rc};
use windows::Win32::UI::Controls::RichEdit::*;
use windows_sys::Win32::{
    Foundation::{FreeLibrary, HMODULE, HWND, POINT, RECT},
    Graphics::Gdi::*,
    System::LibraryLoader::LoadLibraryW,
    UI::{
        Controls::{
            EM_CHARFROMPOS, EM_EMPTYUNDOBUFFER, EM_GETLINECOUNT, EM_POSFROMCHAR, EM_REPLACESEL,
            EM_SETRECT, EM_UNDO,
        },
        WindowsAndMessaging::*,
    },
};

#[cfg(test)]
pub(crate) static NATIVE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub struct NativeText {
    hwnd: HWND,
    parent: HWND,
    library: HMODULE,
    dpi_y: i32,
    measured: Box<Cell<[i32; 2]>>,
    // An HWND must be used and destroyed on the creating UI thread.
    _thread_bound: PhantomData<Rc<()>>,
}
#[derive(Debug)]
pub struct NativeBitmap {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}
/// Maps scalar boundaries, rejecting out-of-range indices.
pub fn utf16_offset(text: &str, scalar: usize) -> Option<usize> {
    if scalar > text.chars().count() {
        return None;
    }
    Some(text.chars().take(scalar).map(char::len_utf16).sum())
}
/// Rejects a native offset inside a surrogate pair instead of splitting an emoji.
pub fn scalar_offset(text: &str, utf16: usize) -> Option<usize> {
    let mut units = 0;
    for (index, ch) in text.chars().enumerate() {
        if units == utf16 {
            return Some(index);
        }
        units += ch.len_utf16();
        if units > utf16 {
            return None;
        }
    }
    (units == utf16).then(|| text.chars().count())
}
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}
fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

impl NativeText {
    /// Creates a hidden native parent and child without touching any app document.
    pub fn new(width: i32, height: i32) -> io::Result<Self> {
        if width <= 0 || height <= 0 {
            return Err(invalid("native size must be positive"));
        }
        let dll = wide("Msftedit.dll");
        let class = wide("STATIC");
        // SAFETY: NUL-terminated buffers live through calls; null optional parameters are valid.
        let library = unsafe { LoadLibraryW(dll.as_ptr()) };
        if library.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: this creates an unshown built-in window on the current thread.
        let parent = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                ptr::null(),
                WS_POPUP | WS_CLIPCHILDREN,
                0,
                0,
                width,
                height,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null(),
            )
        };
        if parent.is_null() {
            let error = io::Error::last_os_error();
            // SAFETY: owns a successful LoadLibrary reference.
            unsafe {
                FreeLibrary(library);
            }
            return Err(error);
        }
        // SAFETY: MSFTEDIT_CLASS is registered by the loaded DLL; parent is owned and live.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                MSFTEDIT_CLASS.as_ptr(),
                ptr::null(),
                WS_CHILD
                    | WS_CLIPSIBLINGS
                    | ES_MULTILINE as u32
                    | ES_AUTOHSCROLL as u32
                    | ES_WANTRETURN as u32,
                0,
                0,
                width,
                height,
                parent,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null(),
            )
        };
        if hwnd.is_null() {
            let error = io::Error::last_os_error();
            // SAFETY: both resources are owned and child creation failed.
            unsafe {
                DestroyWindow(parent);
                FreeLibrary(library);
            }
            return Err(error);
        }
        // SAFETY: GetDC/ReleaseDC is paired on a live window on this thread.
        let dpi_y = unsafe {
            let dc = GetDC(hwnd);
            let dpi = GetDeviceCaps(dc, LOGPIXELSY as i32);
            ReleaseDC(hwnd, dc);
            dpi.max(96)
        };
        let measured = Box::new(Cell::new([0, 0]));
        // SAFETY: the Box keeps this callback state at a stable address until after parent
        // destruction. The callback only runs on this owning thread.
        unsafe {
            SetWindowLongPtrW(
                parent,
                GWLP_USERDATA,
                &*measured as *const Cell<[i32; 2]> as isize,
            );
            SetWindowLongPtrW(parent, GWLP_WNDPROC, measurement_proc as *const () as isize);
            SendMessageW(hwnd, EM_SETEVENTMASK, 0, ENM_REQUESTRESIZE as isize);
        }
        let native = Self {
            hwnd,
            parent,
            library,
            dpi_y,
            measured,
            _thread_bound: PhantomData,
        };
        // SAFETY: scalar-only documented RichEdit messages, live owned HWND.
        unsafe {
            SendMessageW(hwnd, EM_SETTARGETDEVICE, 0, 1); // no soft wrapping
            SendMessageW(hwnd, EM_EXLIMITTEXT, 0, i32::MAX as isize);
            SendMessageW(hwnd, EM_SETBKGNDCOLOR, 0, 0x00ffffff);
            SendMessageW(
                hwnd,
                EM_SETTYPOGRAPHYOPTIONS,
                TO_ADVANCEDTYPOGRAPHY as usize,
                TO_ADVANCEDTYPOGRAPHY as isize,
            );
            SendMessageW(
                hwnd,
                EM_SETEDITSTYLE,
                SES_USECTF as usize,
                SES_USECTF as isize,
            );
        }
        let bidi = BIDIOPTIONS {
            cbSize: size_of::<BIDIOPTIONS>() as u32,
            wMask: BOM_UNICODEBIDI as u16,
            wEffects: BOE_UNICODEBIDI as u16,
        };
        // SAFETY: synchronous documented bidirectional options structure.
        unsafe {
            SendMessageW(hwnd, EM_SETBIDIOPTIONS, 0, &bidi as *const _ as isize);
        }
        native.set_rect(width, height);
        Ok(native)
    }
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }
    /// Returns native content extent in current zoomed device pixels, independent of viewport width.
    pub fn measure(&self) -> io::Result<[i32; 2]> {
        self.measured.set([0, 0]);
        // SAFETY: synchronous request sends REQRESIZE to our live parent callback.
        unsafe {
            SendMessageW(self.hwnd, EM_REQUESTRESIZE, 0, 0);
        }
        let size = self.measured.get();
        if size[0] < 0 || size[1] <= 0 {
            return Err(io::Error::other("RichEdit did not report content bounds"));
        }
        Ok(size)
    }
    /// Reconstructs straight RGBA from black/white renders of this same layout.
    /// Antialias edge colors are approximate because GDI blending is background-dependent.
    pub fn render_transparent(&self, width: u32, height: u32) -> io::Result<NativeBitmap> {
        self.render_transparent_at(width, height, [0, 0])
    }
    pub fn render_transparent_at(
        &self,
        width: u32,
        height: u32,
        crop: [i32; 2],
    ) -> io::Result<NativeBitmap> {
        let black = self.render_on_background_at(width, height, [0, 0, 0], crop)?;
        let white = self.render_on_background_at(width, height, [255, 255, 255], crop)?;
        let mut rgba = black.rgba;
        for (pixel, light) in rgba
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(white.rgba.as_chunks::<4>().0.iter())
        {
            let alpha = 255
                - (0..3)
                    .map(|i| light[i].saturating_sub(pixel[i]))
                    .min()
                    .unwrap_or(255);
            for channel in pixel.iter_mut().take(3) {
                *channel = if alpha == 0 {
                    0
                } else {
                    ((u32::from(*channel) * 255 + u32::from(alpha) / 2) / u32::from(alpha)).min(255)
                        as u8
                };
            }
            pixel[3] = alpha;
        }
        Ok(NativeBitmap {
            width,
            height,
            rgba,
        })
    }
    fn set_rect(&self, width: i32, height: i32) {
        let rect = RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        };
        // SAFETY: RichEdit synchronously reads RECT for EM_SETRECT.
        unsafe {
            SendMessageW(self.hwnd, EM_SETRECT, 0, &rect as *const _ as isize);
        }
    }
    pub fn load(&mut self, rich: &RichText) -> io::Result<()> {
        if rich.text.contains('\0') {
            return Err(invalid("RichEdit cannot represent embedded NUL"));
        }
        // RichEdit stores a single CR per paragraph. Preserve LF logical indices.
        if rich.text.contains("\r\n") {
            return Err(invalid("normalize CRLF to LF before native editing"));
        }
        let text = wide(&rich.text.replace('\n', "\r"));
        // SAFETY: live HWND; synchronous WM_SETTEXT reads the NUL-terminated buffer.
        if unsafe { SendMessageW(self.hwnd, WM_SETTEXT, 0, text.as_ptr() as isize) } == 0 {
            return Err(io::Error::other("RichEdit rejected text"));
        }
        self.set_format(&rich.default_format, SCF_DEFAULT)?;
        for run in &rich.runs {
            self.select(run.start..run.end)?;
            self.set_format(&run.format, SCF_SELECTION)?;
        }
        self.select(0..0)?;
        self.message(EM_EMPTYUNDOBUFFER, 0, 0);
        Ok(())
    }
    fn set_format(&self, format: &TextFormat, scope: u32) -> io::Result<()> {
        self.format_fields(
            scope,
            Some(&format.color),
            Some(format.size),
            Some(&format.font),
        )
    }
    pub fn format_selection(&self, color: Option<&str>, size: Option<f32>) -> io::Result<()> {
        self.format_fields(SCF_SELECTION, color, size, None)
    }
    fn format_fields(
        &self,
        scope: u32,
        color: Option<&str>,
        size: Option<f32>,
        font: Option<&str>,
    ) -> io::Result<()> {
        let rgb = color
            .map(|color| u32::from_str_radix(color.strip_prefix('#').unwrap_or(color), 16))
            .transpose()
            .map_err(|_| invalid("native text needs an RGB hex color"))?;
        if rgb.is_some_and(|rgb| rgb > 0xffffff)
            || size.is_some_and(|size| !size.is_finite() || size <= 0.)
        {
            return Err(invalid("invalid native format"));
        }
        let face = match font.unwrap_or_default() {
            "sans" | "hand" => "Arial",
            "mono" => "Consolas",
            face => face,
        };
        let mut cf = CHARFORMAT2W::default();
        cf.Base.cbSize = size_of::<CHARFORMAT2W>() as u32;
        if let Some(rgb) = rgb {
            cf.Base.dwMask |= CFM_COLOR;
            cf.Base.crTextColor = windows::Win32::Foundation::COLORREF(
                ((rgb >> 16) & 255) | (rgb & 0xff00) | ((rgb & 255) << 16),
            );
        }
        if let Some(size) = size {
            cf.Base.dwMask |= CFM_SIZE;
            cf.Base.yHeight = (size * 1440. / self.dpi_y as f32).round() as i32;
        }
        if font.is_some() {
            cf.Base.dwMask |= CFM_FACE;
        }
        for (target, value) in cf
            .Base
            .szFaceName
            .iter_mut()
            .take(31)
            .zip(face.encode_utf16())
        {
            *target = value;
        }
        // SAFETY: struct matches the enabled Windows bindings and stays live during SendMessage.
        if unsafe {
            SendMessageW(
                self.hwnd,
                EM_SETCHARFORMAT,
                scope as usize,
                &cf as *const _ as isize,
            )
        } == 0
        {
            return Err(io::Error::other("RichEdit rejected character format"));
        }
        Ok(())
    }
    pub fn text(&self) -> String {
        let length = GETTEXTLENGTHEX {
            flags: GTL_NUMCHARS | GTL_PRECISE,
            codepage: 1200,
        };
        // SAFETY: GETTEXTLENGTHEX has the documented layout and is synchronously read.
        let len = unsafe {
            SendMessageW(
                self.hwnd,
                EM_GETTEXTLENGTHEX,
                &length as *const _ as usize,
                0,
            )
        }
        .max(0) as usize;
        let mut buffer = vec![0u16; len + 1];
        let query = GETTEXTEX {
            cb: ((len + 1) * 2) as u32,
            flags: GT_DEFAULT,
            codepage: 1200,
            ..Default::default()
        };
        // SAFETY: query declares the writable buffer's exact byte capacity.
        let copied = unsafe {
            SendMessageW(
                self.hwnd,
                EM_GETTEXTEX,
                &query as *const _ as usize,
                buffer.as_mut_ptr() as isize,
            )
        }
        .max(0) as usize;
        String::from_utf16_lossy(&buffer[..copied.min(len)]).replace('\r', "\n")
    }
    pub fn select(&self, range: Range<usize>) -> io::Result<()> {
        let text = self.text();
        if range.start > range.end {
            return Err(invalid("reversed selection"));
        }
        let start = utf16_offset(&text, range.start)
            .and_then(|n| i32::try_from(n).ok())
            .ok_or_else(|| invalid("selection start out of bounds"))?;
        let end = utf16_offset(&text, range.end)
            .and_then(|n| i32::try_from(n).ok())
            .ok_or_else(|| invalid("selection end out of bounds"))?;
        self.select_units(start, end);
        Ok(())
    }
    fn select_units(&self, start: i32, end: i32) {
        let range = CHARRANGE {
            cpMin: start,
            cpMax: end,
        };
        // SAFETY: live HWND; synchronous input CHARRANGE.
        unsafe {
            SendMessageW(self.hwnd, EM_EXSETSEL, 0, &range as *const _ as isize);
        }
    }
    pub fn selection(&self) -> io::Result<Range<usize>> {
        let mut range = CHARRANGE::default();
        // SAFETY: live HWND; writable correctly sized output structure.
        unsafe {
            SendMessageW(self.hwnd, EM_EXGETSEL, 0, &mut range as *mut _ as isize);
        }
        let text = self.text();
        Ok(scalar_offset(&text, range.cpMin as usize)
            .ok_or_else(|| invalid("selection splits UTF-16 character"))?
            ..scalar_offset(&text, range.cpMax as usize)
                .ok_or_else(|| invalid("selection splits UTF-16 character"))?)
    }
    pub fn selected_format(&self) -> TextFormat {
        let mut cf = CHARFORMAT2W::default();
        cf.Base.cbSize = size_of::<CHARFORMAT2W>() as u32;
        // SAFETY: live HWND; writable CHARFORMAT2W advertises its actual size.
        unsafe {
            SendMessageW(
                self.hwnd,
                EM_GETCHARFORMAT,
                SCF_SELECTION as usize,
                &mut cf as *mut _ as isize,
            );
        }
        let color = cf.Base.crTextColor.0;
        let face_end = cf
            .Base
            .szFaceName
            .iter()
            .position(|n| *n == 0)
            .unwrap_or(32);
        TextFormat {
            color: format!(
                "#{:02x}{:02x}{:02x}",
                color & 255,
                (color >> 8) & 255,
                (color >> 16) & 255
            ),
            font: String::from_utf16_lossy(&cf.Base.szFaceName[..face_end]),
            size: cf.Base.yHeight as f32 * self.dpi_y as f32 / 1440.,
        }
    }
    /// Extracts actual native formatting after edits, retaining item metadata.
    /// Run extraction is linear native calls; do it on commit/debounce, not every frame.
    pub fn snapshot(&self, source: &serde_json::Value) -> io::Result<RichText> {
        let selection = self.selection()?;
        let mut item = source.clone();
        if !item.is_object() {
            item = serde_json::json!({});
        }
        item["text"] = serde_json::json!(self.text());
        item.as_object_mut().map(|map| map.remove("runs"));
        let mut rich = RichText::from_item(&item);
        rich.runs.clear();
        let mut offset = 0;
        for (index, ch) in rich.text.chars().enumerate() {
            let end = offset + ch.len_utf16() as i32;
            self.select_units(offset, end);
            offset = end;
            let format = self.selected_format();
            if let Some(last) = rich.runs.last_mut().filter(|run| run.format == format) {
                last.end = index + 1;
            } else {
                rich.runs.push(FormatRun {
                    start: index,
                    end: index + 1,
                    format,
                });
            }
        }
        self.select(selection)?;
        Ok(rich)
    }
    pub fn key(&self, key: u16) {
        self.message(WM_KEYDOWN, usize::from(key), 1);
        if key == 0x0d {
            self.message(WM_CHAR, usize::from(key), 1);
        }
        self.message(WM_KEYUP, usize::from(key), 0xc000_0001_u32 as isize);
    }
    pub fn undo(&self, redo: bool) -> bool {
        self.message(if redo { EM_REDO } else { EM_UNDO }, 0, 0) != 0
    }
    pub fn word_at(&self, scalar: usize) -> io::Result<Range<usize>> {
        let text = self.text();
        if text.is_empty() {
            return Ok(0..0);
        }
        let scalar = scalar.min(text.chars().count() - 1);
        let current =
            utf16_offset(&text, scalar).ok_or_else(|| invalid("word offset out of bounds"))?;
        let after =
            utf16_offset(&text, scalar + 1).ok_or_else(|| invalid("word end out of bounds"))?;
        let start = self.message(EM_FINDWORDBREAK, WB_MOVEWORDPREV as usize, after as isize);
        let end = self.message(EM_FINDWORDBREAK, WB_MOVEWORDNEXT as usize, current as isize);
        let start = scalar_offset(&text, start.max(0) as usize)
            .unwrap_or(scalar)
            .min(scalar);
        let end = scalar_offset(&text, end.max(0) as usize)
            .unwrap_or(scalar + 1)
            .max(scalar + 1);
        let end = text
            .chars()
            .enumerate()
            .take(end)
            .skip(start)
            .filter(|(_, ch)| !ch.is_whitespace())
            .last()
            .map_or(end, |(i, _)| i + 1);
        Ok(start..end)
    }
    pub fn hit(&self, position: [i32; 2]) -> Option<usize> {
        let point = POINT {
            x: position[0],
            y: position[1],
        };
        let result = self.message(EM_CHARFROMPOS, 0, &point as *const _ as isize);
        let text = self.text();
        let offset = usize::try_from(result).ok()?;
        scalar_offset(&text, offset).or_else(|| scalar_offset(&text, offset.saturating_sub(1)))
    }
    pub fn scroll(&self, offset: [i32; 2]) -> [i32; 2] {
        let mut point = POINT {
            x: offset[0],
            y: offset[1],
        };
        self.message(EM_SETSCROLLPOS, 0, &point as *const _ as isize);
        self.message(EM_GETSCROLLPOS, 0, &mut point as *mut _ as isize);
        [point.x, point.y]
    }
    pub fn position(&self, scalar: usize) -> Option<[i32; 2]> {
        let offset = utf16_offset(&self.text(), scalar)?;
        let mut point = POINT { x: 0, y: 0 };
        self.message(
            EM_POSFROMCHAR,
            &mut point as *mut _ as usize,
            offset as isize,
        );
        Some([point.x, point.y])
    }
    pub fn show_selection(&self, show: bool) {
        self.message(EM_HIDESELECTION, usize::from(!show), 0);
    }
    fn message(&self, message: u32, w: usize, l: isize) -> isize {
        // SAFETY: the owned HWND is live. Pointer arguments are synchronous.
        unsafe { SendMessageW(self.hwnd, message, w, l) }
    }
    pub fn insert_text(&self, text: &str) -> io::Result<()> {
        if text.contains('\0') || text.contains("\r\n") {
            return Err(invalid("native insertion requires LF and no NUL"));
        }
        let buffer = wide(&text.replace('\n', "\r"));
        // SAFETY: synchronous NUL-terminated input; wParam enables native undo.
        unsafe {
            SendMessageW(self.hwnd, EM_REPLACESEL, 1, buffer.as_ptr() as isize);
        }
        Ok(())
    }
    pub fn line_count(&self) -> usize {
        // SAFETY: scalar-only query on the owned HWND.
        unsafe { SendMessageW(self.hwnd, EM_GETLINECOUNT, 0, 0).max(0) as usize }
    }
    pub fn set_zoom(&self, numerator: u32, denominator: u32) -> io::Result<()> {
        if numerator == 0 || denominator == 0 || numerator > 65535 || denominator > 65535 {
            return Err(invalid("invalid zoom ratio"));
        }
        // SAFETY: scalar-only documented RichEdit zoom operation.
        if unsafe {
            SendMessageW(
                self.hwnd,
                EM_SETZOOM,
                numerator as usize,
                denominator as isize,
            )
        } == 0
        {
            return Err(invalid("RichEdit rejected zoom ratio"));
        }
        Ok(())
    }
    /// Rasterizes the existing client layout, without EM_FORMATRANGE/printer reflow.
    /// Opaque white background for this feasibility bridge; alpha compositing is not implemented.
    pub fn render(&self, width: u32, height: u32) -> io::Result<NativeBitmap> {
        self.render_on_background(width, height, [255, 255, 255])
    }
    pub fn render_on_background(
        &self,
        width: u32,
        height: u32,
        background: [u8; 3],
    ) -> io::Result<NativeBitmap> {
        self.render_on_background_at(width, height, background, [0, 0])
    }
    fn render_on_background_at(
        &self,
        width: u32,
        height: u32,
        background: [u8; 3],
        crop: [i32; 2],
    ) -> io::Result<NativeBitmap> {
        if width == 0 || height == 0 || width > 16384 || height > 16384 {
            return Err(invalid("invalid bitmap size"));
        }
        let byte_len = width as usize * height as usize * 4;
        if byte_len > 64 * 1024 * 1024 {
            return Err(invalid(
                "native raster exceeds 64 MiB budget; clip to viewport",
            ));
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = ptr::null_mut();
        // SAFETY: all GDI objects are owned locally, selected out before deletion, and the
        // DIB pointer is read only while allocated after GdiFlush completes its writes.
        unsafe {
            let dc = CreateCompatibleDC(ptr::null_mut());
            if dc.is_null() {
                return Err(io::Error::last_os_error());
            }
            let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
            if bitmap.is_null() {
                DeleteDC(dc);
                return Err(io::Error::last_os_error());
            }
            let previous = SelectObject(dc, bitmap);
            let color = u32::from(background[0])
                | (u32::from(background[1]) << 8)
                | (u32::from(background[2]) << 16);
            SendMessageW(self.hwnd, EM_SETBKGNDCOLOR, 0, color as isize);
            for pixel in std::slice::from_raw_parts_mut(bits.cast::<u8>(), byte_len)
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
            {
                pixel.copy_from_slice(&[background[2], background[1], background[0], 255]);
            }
            SetViewportOrgEx(dc, -crop[0], -crop[1], ptr::null_mut());
            SendMessageW(self.hwnd, WM_PRINTCLIENT, dc as usize, PRF_CLIENT as isize);
            GdiFlush();
            let mut rgba = std::slice::from_raw_parts(bits.cast::<u8>(), byte_len).to_vec();
            for pixel in rgba.as_chunks_mut::<4>().0.iter_mut() {
                pixel.swap(0, 2);
                pixel[3] = 255;
            }
            SelectObject(dc, previous);
            DeleteObject(bitmap);
            DeleteDC(dc);
            Ok(NativeBitmap {
                width,
                height,
                rgba,
            })
        }
    }
}
// SAFETY: installed only on our private parent window; Windows dispatches on its owner
// thread. GWLP_USERDATA is a stable Box<Cell<_>> kept alive until DestroyWindow returns.
unsafe extern "system" fn measurement_proc(
    hwnd: HWND,
    msg: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    if msg == WM_NOTIFY && lparam != 0 {
        // SAFETY: WM_NOTIFY supplies an NMHDR prefix; only REQRESIZE is read as that type.
        let header =
            unsafe { ptr::read_unaligned(lparam as *const windows::Win32::UI::Controls::NMHDR) };
        if header.code == EN_REQUESTRESIZE {
            // SAFETY: EN_REQUESTRESIZE supplies REQRESIZE, potentially four-byte aligned.
            let request = unsafe { ptr::read_unaligned(lparam as *const REQRESIZE) };
            // SAFETY: userdata belongs to the owning NativeText for this callback lifetime.
            let state = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Cell<[i32; 2]> };
            if !state.is_null() {
                unsafe {
                    (*state).set([
                        request.rc.right - request.rc.left,
                        request.rc.bottom - request.rc.top,
                    ]);
                }
            }
            return 0;
        }
    }
    // SAFETY: remaining messages use normal Windows default handling.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}
impl Drop for NativeText {
    fn drop(&mut self) {
        // SAFETY: !Send/!Sync keeps destruction on the owner thread. Parent destroys child;
        // only after that is the owned DLL reference released.
        unsafe {
            DestroyWindow(self.parent);
            FreeLibrary(self.library);
        }
    }
}
#[cfg(test)]
#[path = "native_text_tests.rs"]
mod tests;
