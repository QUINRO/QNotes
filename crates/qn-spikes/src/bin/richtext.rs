//! S6: windowless RichEdit (`ITextServices2::TxDrawD2D`) hosted by our own `ITextHost`.
//!
//! No HWND is involved. The host answers the ~39 `ITextHost` callbacks, text services draw straight into a
//! Direct2D render target, and we read the pixels back to a PNG for a visual check. Measures draw cost, typing
//! cost, bidi caret positions and which host callbacks RichEdit actually uses.
//!
//! `richtext.exe [wic|gpu] [out_dir]`

use qn_spikes::{gfx::{qpc, qpc_to_ms}, stats::Samples};
use std::{cell::{Cell, RefCell}, collections::BTreeMap, ffi::c_void, path::PathBuf};
use windows::{
    core::*,
    Win32::{
        Foundation::*,
        Graphics::{
            Direct2D::{Common::*, *},
            Direct3D::*,
            Direct3D11::*,
            Dxgi::{Common::*, *},
            Gdi::*,
            Imaging::*,
        },
        System::{Com::*, LibraryLoader::*},
        UI::{
            Controls::RichEdit::*,
            Input::Ime::HIMC,
            WindowsAndMessaging::*,
        },
    },
};

const IID_ITEXTSERVICES2: GUID = GUID::from_u128(0x8d33f741_cf58_11ce_a89d_00aa006cadc5);
const W: u32 = 760;
const H: u32 = 520;

#[derive(Clone, Copy, Default)]
struct Caret {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    visible: bool,
}

#[implement(ITextHost)]
struct Host {
    client: Cell<RECT>,
    cf: Box<CHARFORMATW>,
    pf: Box<PARAFORMAT>,
    bits: Cell<u32>,
    caret: Cell<Caret>,
    notifies: RefCell<Vec<u32>>,
    calls: RefCell<BTreeMap<&'static str, u32>>,
}

impl Host {
    fn hit(&self, name: &'static str) {
        *self.calls.borrow_mut().entry(name).or_insert(0) += 1;
    }
}

#[allow(non_snake_case)]
impl ITextHost_Impl for Host_Impl {
    fn TxGetDC(&self) -> HDC {
        self.hit("TxGetDC");
        unsafe { GetDC(None) }
    }
    fn TxReleaseDC(&self, hdc: HDC) -> i32 {
        self.hit("TxReleaseDC");
        unsafe { ReleaseDC(None, hdc) }
    }
    fn TxShowScrollBar(&self, _: i32, _: BOOL) -> BOOL {
        self.hit("TxShowScrollBar");
        BOOL(0)
    }
    fn TxEnableScrollBar(&self, _: SCROLLBAR_CONSTANTS, _: i32) -> BOOL {
        self.hit("TxEnableScrollBar");
        BOOL(0)
    }
    fn TxSetScrollRange(&self, _: i32, _: i32, _: i32, _: BOOL) -> BOOL {
        self.hit("TxSetScrollRange");
        BOOL(0)
    }
    fn TxSetScrollPos(&self, _: i32, _: i32, _: BOOL) -> BOOL {
        self.hit("TxSetScrollPos");
        BOOL(0)
    }
    fn TxInvalidateRect(&self, _: *mut RECT, _: BOOL) {
        self.hit("TxInvalidateRect");
    }
    fn TxViewChange(&self, _: BOOL) {
        self.hit("TxViewChange");
    }
    fn TxCreateCaret(&self, _: HBITMAP, w: i32, h: i32) -> BOOL {
        self.hit("TxCreateCaret");
        let mut c = self.caret.get();
        c.w = w;
        c.h = h;
        self.caret.set(c);
        BOOL(1)
    }
    fn TxShowCaret(&self, show: BOOL) -> BOOL {
        self.hit("TxShowCaret");
        let mut c = self.caret.get();
        c.visible = show.as_bool();
        self.caret.set(c);
        BOOL(1)
    }
    fn TxSetCaretPos(&self, x: i32, y: i32) -> BOOL {
        self.hit("TxSetCaretPos");
        let mut c = self.caret.get();
        c.x = x;
        c.y = y;
        self.caret.set(c);
        BOOL(1)
    }
    fn TxSetTimer(&self, _: u32, _: u32) -> BOOL {
        self.hit("TxSetTimer");
        BOOL(1)
    }
    fn TxKillTimer(&self, _: u32) {
        self.hit("TxKillTimer");
    }
    fn TxScrollWindowEx(&self, _: i32, _: i32, _: *mut RECT, _: *mut RECT, _: HRGN, _: *mut RECT, _: SCROLL_WINDOW_FLAGS) {
        self.hit("TxScrollWindowEx");
    }
    fn TxSetCapture(&self, _: BOOL) {
        self.hit("TxSetCapture");
    }
    fn TxSetFocus(&self) {
        self.hit("TxSetFocus");
    }
    fn TxSetCursor(&self, _: HCURSOR, _: BOOL) {
        self.hit("TxSetCursor");
    }
    fn TxScreenToClient(&self, _: *mut POINT) -> BOOL {
        self.hit("TxScreenToClient");
        BOOL(1)
    }
    fn TxClientToScreen(&self, _: *mut POINT) -> BOOL {
        self.hit("TxClientToScreen");
        BOOL(1)
    }
    fn TxActivate(&self, old: *mut i32) -> Result<()> {
        self.hit("TxActivate");
        unsafe { *old = 0 };
        Ok(())
    }
    fn TxDeactivate(&self, _: i32) -> Result<()> {
        self.hit("TxDeactivate");
        Ok(())
    }
    fn TxGetClientRect(&self, prc: *mut RECT) -> Result<()> {
        self.hit("TxGetClientRect");
        unsafe { *prc = self.client.get() };
        Ok(())
    }
    fn TxGetViewInset(&self, prc: *mut RECT) -> Result<()> {
        self.hit("TxGetViewInset");
        unsafe { *prc = RECT::default() };
        Ok(())
    }
    fn TxGetCharFormat(&self, ppcf: *const *const CHARFORMATW) -> Result<()> {
        self.hit("TxGetCharFormat");
        unsafe { *(ppcf as *mut *const CHARFORMATW) = &*self.cf };
        Ok(())
    }
    fn TxGetParaFormat(&self, pppf: *const *const PARAFORMAT) -> Result<()> {
        self.hit("TxGetParaFormat");
        unsafe { *(pppf as *mut *const PARAFORMAT) = &*self.pf };
        Ok(())
    }
    fn TxGetSysColor(&self, index: SYS_COLOR_INDEX) -> COLORREF {
        self.hit("TxGetSysColor");
        COLORREF(unsafe { GetSysColor(index) })
    }
    fn TxGetBackStyle(&self, style: *mut TXTBACKSTYLE) -> Result<()> {
        self.hit("TxGetBackStyle");
        unsafe { *style = TXTBACK_TRANSPARENT };
        Ok(())
    }
    fn TxGetMaxLength(&self, len: *mut u32) -> Result<()> {
        self.hit("TxGetMaxLength");
        unsafe { *len = u32::MAX };
        Ok(())
    }
    fn TxGetScrollBars(&self, bars: *mut u32) -> Result<()> {
        self.hit("TxGetScrollBars");
        unsafe { *bars = 0 };
        Ok(())
    }
    fn TxGetPasswordChar(&self) -> Result<i8> {
        self.hit("TxGetPasswordChar");
        Ok(0)
    }
    fn TxGetAcceleratorPos(&self, pos: *mut i32) -> Result<()> {
        self.hit("TxGetAcceleratorPos");
        unsafe { *pos = -1 };
        Ok(())
    }
    fn TxGetExtent(&self, _: *mut SIZE) -> Result<()> {
        self.hit("TxGetExtent");
        Err(E_NOTIMPL.into())
    }
    fn OnTxCharFormatChange(&self, _: *const CHARFORMATW) -> Result<()> {
        self.hit("OnTxCharFormatChange");
        Ok(())
    }
    fn OnTxParaFormatChange(&self, _: *const PARAFORMAT) -> Result<()> {
        self.hit("OnTxParaFormatChange");
        Ok(())
    }
    fn TxGetPropertyBits(&self, mask: u32, bits: *mut u32) -> Result<()> {
        self.hit("TxGetPropertyBits");
        unsafe { *bits = self.bits.get() & mask };
        Ok(())
    }
    fn TxNotify(&self, code: u32, _: *mut c_void) -> Result<()> {
        self.hit("TxNotify");
        self.notifies.borrow_mut().push(code);
        Ok(())
    }
    fn TxImmGetContext(&self) -> HIMC {
        self.hit("TxImmGetContext");
        HIMC::default()
    }
    fn TxImmReleaseContext(&self, _: HIMC) {
        self.hit("TxImmReleaseContext");
    }
    fn TxGetSelectionBarWidth(&self, w: *mut i32) -> Result<()> {
        self.hit("TxGetSelectionBarWidth");
        unsafe { *w = 0 };
        Ok(())
    }
}

fn utf16z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn send(ts: &ITextServices2, msg: u32, w: usize, l: isize) -> isize {
    let mut r = LRESULT(0);
    unsafe {
        let _ = ts.TxSendMessage(msg, WPARAM(w), LPARAM(l), &mut r);
    }
    r.0
}

fn create_text_services(host: &ITextHost) -> Result<(ITextServices2, &'static str)> {
    type CreateFn = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> HRESULT;
    for (dll, name) in [(w!("msftedit.dll"), "msftedit.dll"), (w!("riched20.dll"), "riched20.dll")] {
        unsafe {
            let Ok(module) = LoadLibraryW(dll) else { continue };
            let Some(proc) = GetProcAddress(module, s!("CreateTextServices")) else { continue };
            let f: CreateFn = std::mem::transmute(proc);
            let mut unk = std::ptr::null_mut();
            f(std::ptr::null_mut(), host.as_raw(), &mut unk).ok()?;
            let unk = IUnknown::from_raw(unk);
            let mut out = std::ptr::null_mut();
            unk.query(&IID_ITEXTSERVICES2, &mut out).ok()?;
            return Ok((ITextServices2::from_raw(out), name));
        }
    }
    Err(Error::new(E_FAIL, "CreateTextServices not found"))
}

struct Target {
    rt: ID2D1RenderTarget,
    readback: Box<dyn Fn() -> Result<Vec<u8>>>, // tightly packed BGRA, W*H*4
    label: &'static str,
}

fn wic_target(d2d: &ID2D1Factory) -> Result<Target> {
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let bmp = wic.CreateBitmap(W, H, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnDemand)?;
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_UNKNOWN, alphaMode: D2D1_ALPHA_MODE_UNKNOWN },
            dpiX: 96.0,
            dpiY: 96.0,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };
        let rt = d2d.CreateWicBitmapRenderTarget(&bmp, &props)?;
        let bmp2 = bmp.clone();
        Ok(Target {
            rt,
            label: "WIC software bitmap",
            readback: Box::new(move || {
                let rect = WICRect { X: 0, Y: 0, Width: W as i32, Height: H as i32 };
                let lock = bmp2.Lock(&rect, WICBitmapLockRead.0 as u32)?;
                let stride = lock.GetStride()?;
                let mut size = 0u32;
                let mut ptr = std::ptr::null_mut();
                lock.GetDataPointer(&mut size, &mut ptr)?;
                let mut out = Vec::with_capacity((W * H * 4) as usize);
                for y in 0..H as usize {
                    out.extend_from_slice(std::slice::from_raw_parts(ptr.add(y * stride as usize), (W * 4) as usize));
                }
                Ok(out)
            }),
        })
    }
}

fn gpu_target() -> Result<Target> {
    unsafe {
        let mut dev = None;
        let mut ctx = None;
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut dev),
            None,
            Some(&mut ctx),
        )?;
        let dev = dev.unwrap();
        let ctx = ctx.unwrap();
        eprintln!("s1 device ok");
        let dxgi: IDXGIDevice = dev.cast()?;
        let d2d: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let d2d_dev = d2d.CreateDevice(&dxgi)?;
        eprintln!("s2 d2d device ok");
        let dc = d2d_dev.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
        eprintln!("s3 dc ok");

        let mut desc = D3D11_TEXTURE2D_DESC {
            Width: W,
            Height: H,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            ..Default::default()
        };
        let mut tex = None;
        dev.CreateTexture2D(&desc, None, Some(&mut tex))?;
        let tex = tex.unwrap();
        eprintln!("s4 tex ok");
        let surface: IDXGISurface = tex.cast()?;
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
            ..Default::default()
        };
        let bitmap = dc.CreateBitmapFromDxgiSurface(&surface, Some(&props))?;
        dc.SetTarget(&bitmap);
        eprintln!("s5 bitmap ok");
        let rt: ID2D1RenderTarget = dc.cast()?;

        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        let mut stage = None;
        dev.CreateTexture2D(&desc, None, Some(&mut stage))?;
        let stage = stage.unwrap();

        let (tex2, ctx2) = (tex.clone(), ctx.clone());
        Ok(Target {
            rt,
            label: "D3D11 GPU texture (ID2D1DeviceContext)",
            readback: Box::new(move || {
                ctx2.CopyResource(&stage, &tex2);
                let mut m = D3D11_MAPPED_SUBRESOURCE::default();
                ctx2.Map(&stage, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
                let mut out = Vec::with_capacity((W * H * 4) as usize);
                for y in 0..H as usize {
                    out.extend_from_slice(std::slice::from_raw_parts((m.pData as *const u8).add(y * m.RowPitch as usize), (W * 4) as usize));
                }
                ctx2.Unmap(&stage, 0);
                Ok(out)
            }),
        })
    }
}

fn save_png(bgra: &[u8], path: &PathBuf) {
    let mut rgba = bgra.to_vec();
    for p in rgba.chunks_exact_mut(4) {
        p.swap(0, 2);
    }
    image::save_buffer(path, &rgba, W, H, image::ColorType::Rgba8).expect("png");
}

struct Ctx {
    ts: ITextServices2,
    host: ComObject<Host>,
    rt: ID2D1RenderTarget,
    brush: ID2D1SolidColorBrush,
}

impl Ctx {
    fn draw(&self, with_caret: bool) -> Result<()> {
        unsafe {
            self.rt.BeginDraw();
            self.rt.Clear(Some(&D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 }));
            let mut rc = RECTL { left: 0, top: 0, right: W as i32, bottom: H as i32 };
            let r = self.ts.TxDrawD2D(&self.rt, &mut rc, std::ptr::null_mut(), TXTVIEW_ACTIVE.0);
            if with_caret {
                let c = self.host.caret.get();
                if c.visible {
                    self.rt.FillRectangle(
                        &D2D_RECT_F { left: c.x as f32, top: c.y as f32, right: (c.x + c.w.max(2)) as f32, bottom: (c.y + c.h) as f32 },
                        &self.brush,
                    );
                }
            }
            self.rt.EndDraw(None, None)?;
            r
        }
    }
}

fn main() -> Result<()> {
    let mode = std::env::args().nth(1).unwrap_or_else(|| "wic".into());
    let out_dir = PathBuf::from(std::env::args().nth(2).unwrap_or_else(|| "../audit/m0".into()));
    std::fs::create_dir_all(&out_dir).ok();
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };

    let d2d: ID2D1Factory = unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
    let target = if mode == "gpu" { gpu_target()? } else { wic_target(&d2d)? };
    println!("target: {}", target.label);
    unsafe { target.rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE) };
    let brush = unsafe { target.rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 1.0 }, None)? };

    // ---- host ----
    let mut cf = Box::new(CHARFORMATW::default());
    cf.cbSize = size_of::<CHARFORMATW>() as u32;
    cf.dwMask = CFM_FACE | CFM_SIZE | CFM_COLOR;
    cf.yHeight = 300; // twips = 15 pt = 20 px at 96 dpi
    cf.crTextColor = COLORREF(0x00202020);
    for (i, c) in "Segoe UI".encode_utf16().enumerate() {
        cf.szFaceName[i] = c;
    }
    let mut pf = Box::new(PARAFORMAT::default());
    pf.cbSize = size_of::<PARAFORMAT>() as u32;

    let bits = TXTBIT_RICHTEXT | TXTBIT_MULTILINE | TXTBIT_WORDWRAP | TXTBIT_D2DDWRITE | TXTBIT_ALLOWBEEP | TXTBIT_SAVESELECTION;
    let host = ComObject::new(Host {
        client: Cell::new(RECT { left: 0, top: 0, right: W as i32, bottom: H as i32 }),
        cf,
        pf,
        bits: Cell::new(bits),
        caret: Cell::new(Caret::default()),
        notifies: RefCell::new(Vec::new()),
        calls: RefCell::new(BTreeMap::new()),
    });
    let itf: ITextHost = host.to_interface();
    let (ts, dll) = create_text_services(&itf)?;
    println!("text services created from {dll}");

    let ctx = Ctx { ts, host, rt: target.rt.clone(), brush };
    let ts = &ctx.ts;
    unsafe {
        let mut rect = RECT { left: 0, top: 0, right: W as i32, bottom: H as i32 };
        ts.OnTxInPlaceActivate(&mut rect)?;
        ts.OnTxUIActivate()?;
    }
    send(ts, WM_SETFOCUS, 0, 0);

    // ---- content ----
    let paragraphs = [
        "QNotes text box: windowless RichEdit drawn by Direct2D",
        "مرحبا بالعالم، هذه ملاحظة مكتوبة باللغة العربية مع أرقام ١٢٣ و 456.",
        "Meeting at 3:30 مع الدكتور أحمد about the Q4 تقرير 2026 (final).",
        "日本語のテキスト and 한국어 and Ελληνικά and Русский text.",
        "Emoji 🙂 ✓ combining e\u{301} ligature ﷽ end.",
    ];
    let text = paragraphs.join("\r");
    let tz = utf16z(&text);
    unsafe { ts.TxSetText(PCWSTR(tz.as_ptr()))? };
    let mut got = BSTR::new();
    unsafe { ts.TxGetText(&mut got)? };
    let roundtrip = got.to_string() == text;
    println!("text round trip (Arabic/CJK/emoji preserved): {roundtrip}  len(utf16)={} expected={}", got.len(), text.encode_utf16().count());
    if !roundtrip { let g = got.to_string(); let d = g.chars().zip(text.chars()).position(|(a, b)| a != b); println!("  first difference at char {d:?}: got {:?} want {:?}", d.and_then(|i| g.chars().nth(i)), d.and_then(|i| text.chars().nth(i))); }

    // paragraph 2 is right-to-left
    let p1_len = paragraphs[0].encode_utf16().count() as i32 + 1;
    let p2_len = paragraphs[1].encode_utf16().count() as i32;
    let mut sel = CHARRANGE { cpMin: p1_len, cpMax: p1_len + p2_len };
    send(ts, EM_EXSETSEL, 0, &mut sel as *mut _ as isize);
    let mut pf2 = PARAFORMAT2::default();
    pf2.Base.cbSize = size_of::<PARAFORMAT2>() as u32;
    pf2.Base.dwMask = PFM_RTLPARA;
    pf2.Base.Anonymous.wEffects = 1; // PFE_RTLPARA
    let r = send(ts, EM_SETPARAFORMAT, 0, &mut pf2 as *mut _ as isize);
    println!("EM_SETPARAFORMAT RTL paragraph -> {r}");
    let mut sel0 = CHARRANGE { cpMin: 0, cpMax: 0 };
    send(ts, EM_EXSETSEL, 0, &mut sel0 as *mut _ as isize);

    // natural size
    let (mut nw, mut nh, mut asc) = (0i32, 0i32, 0i32);
    unsafe {
        let hdc = GetDC(None);
        let ext = SIZE { cx: W as i32, cy: 1 };
        let r = ts.TxGetNaturalSize2(DVASPECT_CONTENT.0 as u32, hdc, HDC::default(), std::ptr::null_mut(), TXTNS_FITTOCONTENT.0 as u32, &ext, &mut nw, &mut nh, &mut asc);
        ReleaseDC(None, hdc);
        println!("natural size at width {W}: {nw} x {nh} (ascent {asc}) result {:?}", r.is_ok());
    }

    // ---- render 1: plain ----
    ctx.draw(true)?;
    save_png(&(target.readback)()?, &out_dir.join(format!("s6_text_{mode}.png")));

    // ---- render 2: selection across the mixed paragraph + caret ----
    let p3_start = p1_len + p2_len + 1;
    let mut sel = CHARRANGE { cpMin: p3_start + 11, cpMax: p3_start + 34 };
    send(ts, EM_EXSETSEL, 0, &mut sel as *mut _ as isize);
    ctx.draw(true)?;
    save_png(&(target.readback)()?, &out_dir.join(format!("s6_selection_{mode}.png")));

    // ---- bidi caret table over the mixed paragraph ----
    println!("caret table, mixed paragraph (logical index -> x,y):");
    let mut row = String::new();
    for i in 0..=24 {
        let idx = p3_start + i;
        let mut pt = POINTL::default();
        send(ts, 0x00D6, &mut pt as *mut _ as usize, idx as isize);
        row.push_str(&format!("{i}:{}  ", pt.x));
    }
    println!("{row}");

    // ---- draw cost ----
    let mut s = Samples::default();
    for _ in 0..200 {
        let t0 = qpc();
        ctx.draw(false)?;
        s.push(qpc_to_ms(qpc() - t0));
    }
    println!("{}", s.summary("draw 5 paragraphs (BeginDraw..EndDraw)"));

    // ---- typing cost: 120 chars, redraw after each ----
    let mut set_end = CHARRANGE { cpMin: i32::MAX, cpMax: i32::MAX };
    send(ts, EM_EXSETSEL, 0, &mut set_end as *mut _ as isize);
    let mut send_t = Samples::default();
    let mut draw_t = Samples::default();
    for ch in "typing performance test with some more words in it, then مزيد من النص العربي هنا ثم نهاية.".chars().cycle().take(120) {
        let mut buf = [0u16; 2];
        let unit = ch.encode_utf16(&mut buf)[0];
        let t0 = qpc();
        send(ts, WM_CHAR, unit as usize, 1);
        let t1 = qpc();
        ctx.draw(true)?;
        let t2 = qpc();
        send_t.push(qpc_to_ms(t1 - t0));
        draw_t.push(qpc_to_ms(t2 - t1));
    }
    println!("{}", send_t.summary("WM_CHAR through text services"));
    println!("{}", draw_t.summary("redraw after keystroke"));
    save_png(&(target.readback)()?, &out_dir.join(format!("s6_typed_{mode}.png")));

    // ---- large document ----
    let big: String = (0..40).map(|i| format!("Paragraph {i}: the quick brown fox jumps over the lazy dog. مرحبا بالعالم هذه فقرة طويلة نسبيا لاختبار الأداء {i}. Lorem ipsum dolor sit amet, consectetur.")).collect::<Vec<_>>().join("\r");
    let bz = utf16z(&big);
    let t0 = qpc();
    unsafe { ts.TxSetText(PCWSTR(bz.as_ptr()))? };
    println!("set {} chars: {:.1} ms", big.encode_utf16().count(), qpc_to_ms(qpc() - t0));
    let mut s = Samples::default();
    for _ in 0..60 {
        let t0 = qpc();
        ctx.draw(false)?;
        s.push(qpc_to_ms(qpc() - t0));
    }
    println!("{}", s.summary("draw 40 long paragraphs"));

    // ---- host callbacks actually used ----
    println!("host callbacks used:");
    for (k, v) in ctx.host.calls.borrow().iter() {
        println!("  {k}: {v}");
    }
    let n = ctx.host.notifies.borrow();
    println!("notifications: {} (codes: {:?})", n.len(), n.iter().take(8).collect::<Vec<_>>());

    unsafe {
        let _ = ts.OnTxUIDeactivate();
        let _ = ts.OnTxInPlaceDeactivate();
    }
    Ok(())
}
