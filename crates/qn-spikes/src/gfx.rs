use std::cell::Cell;
use windows::{
    Win32::{
        Foundation::{HANDLE, HMODULE, HWND, LPARAM, LRESULT, WPARAM},
        Graphics::{
            Direct3D::{
                D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
                Fxc::{D3DCompile, D3DCOMPILE_OPTIMIZATION_LEVEL3},
                ID3DBlob,
            },
            Direct3D11::*,
            Dxgi::{Common::*, *},
        },
        System::{
            LibraryLoader::GetModuleHandleW,
            Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
            Threading::WaitForSingleObjectEx,
        },
        UI::{
            HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
            Input::Pointer::EnableMouseInPointer,
            WindowsAndMessaging::*,
        },
    },
    core::{Interface, PCSTR, PCWSTR, w},
};

pub use windows::core::Result;

pub fn qpc() -> i64 {
    let mut v = 0i64;
    unsafe { QueryPerformanceCounter(&mut v).ok() };
    v
}

pub fn qpc_freq() -> f64 {
    let mut v = 0i64;
    unsafe { QueryPerformanceFrequency(&mut v).ok() };
    v as f64
}

pub fn qpc_to_ms(delta: i64) -> f64 {
    delta as f64 * 1000.0 / qpc_freq()
}

/// Window message sink. Return `Some` to stop default handling.
pub trait Handler {
    fn message(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT>;
}

thread_local! {
    static HANDLER: Cell<Option<*mut dyn Handler>> = const { Cell::new(None) };
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if let Some(ptr) = HANDLER.with(|h| h.get()) {
        // SAFETY: the handler outlives the window and is only touched on the UI thread.
        if let Some(r) = unsafe { (*ptr).message(hwnd, msg, wp, lp) } {
            return r;
        }
    }
    if msg == WM_DESTROY {
        unsafe { PostQuitMessage(0) };
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

pub fn set_handler(h: *mut dyn Handler) {
    HANDLER.with(|c| c.set(Some(h)));
}

pub fn create_window(title: PCWSTR, client_w: i32, client_h: i32) -> Result<HWND> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = EnableMouseInPointer(true);
        let hinst = GetModuleHandleW(None)?;
        let class = w!("QnSpikeWindow");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        };
        RegisterClassW(&wc);
        let mut r = windows::Win32::Foundation::RECT { left: 0, top: 0, right: client_w, bottom: client_h };
        let _ = AdjustWindowRect(&mut r, WS_OVERLAPPEDWINDOW, false);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            title,
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            20,
            20,
            r.right - r.left,
            r.bottom - r.top,
            None,
            None,
            Some(hinst.into()),
            None,
        )?;
        Ok(hwnd)
    }
}

/// Drain the message queue. Returns false once WM_QUIT arrives.
pub fn pump() -> bool {
    unsafe {
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            if msg.message == WM_QUIT {
                return false;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    true
}

pub struct GpuTimer {
    disjoint: Vec<ID3D11Query>,
    start: Vec<ID3D11Query>,
    end: Vec<ID3D11Query>,
    frame: usize,
    pending: Vec<bool>,
}

const RING: usize = 6;

impl GpuTimer {
    pub fn new(dev: &ID3D11Device) -> Result<Self> {
        let mk = |kind: D3D11_QUERY| -> Result<Vec<ID3D11Query>> {
            (0..RING)
                .map(|_| {
                    let mut q = None;
                    unsafe { dev.CreateQuery(&D3D11_QUERY_DESC { Query: kind, MiscFlags: 0 }, Some(&mut q))? };
                    Ok(q.unwrap())
                })
                .collect()
        };
        Ok(Self {
            disjoint: mk(D3D11_QUERY_TIMESTAMP_DISJOINT)?,
            start: mk(D3D11_QUERY_TIMESTAMP)?,
            end: mk(D3D11_QUERY_TIMESTAMP)?,
            frame: 0,
            pending: vec![false; RING],
        })
    }

    pub fn begin(&mut self, ctx: &ID3D11DeviceContext) {
        let i = self.frame % RING;
        unsafe {
            ctx.Begin(&self.disjoint[i]);
            ctx.End(&self.start[i]);
        }
    }

    pub fn end(&mut self, ctx: &ID3D11DeviceContext) {
        let i = self.frame % RING;
        unsafe {
            ctx.End(&self.end[i]);
            ctx.End(&self.disjoint[i]);
        }
        self.pending[i] = true;
        self.frame += 1;
    }

    /// Collect any finished results (in milliseconds).
    pub fn collect(&mut self, ctx: &ID3D11DeviceContext, out: &mut Vec<f64>) {
        for i in 0..RING {
            if !self.pending[i] {
                continue;
            }
            unsafe {
                let mut d = D3D11_QUERY_DATA_TIMESTAMP_DISJOINT::default();
                // The safe wrapper turns S_FALSE ("not ready yet") into Ok(()), so call the vtable
                // directly and require exactly S_OK.
                let get = |q: &ID3D11Query, p: *mut std::ffi::c_void, n: u32| -> bool {
                    let hr = (Interface::vtable(ctx).GetData)(Interface::as_raw(ctx), Interface::as_raw(q), p, n, 0);
                    hr.0 == 0
                };
                if !get(
                    &self.disjoint[i],
                    &mut d as *mut _ as *mut _,
                    size_of::<D3D11_QUERY_DATA_TIMESTAMP_DISJOINT>() as u32,
                ) {
                    continue;
                }
                let (mut a, mut b) = (0u64, 0u64);
                if !(get(&self.start[i], &mut a as *mut _ as *mut _, 8) && get(&self.end[i], &mut b as *mut _ as *mut _, 8)) {
                    continue;
                }
                self.pending[i] = false;
                if !d.Disjoint.as_bool() && d.Frequency > 0 {
                    out.push((b - a) as f64 * 1000.0 / d.Frequency as f64);
                }
            }
        }
    }
}

pub struct Gfx {
    pub hwnd: HWND,
    pub dev: ID3D11Device,
    pub ctx: ID3D11DeviceContext,
    pub sc: IDXGISwapChain2,
    pub waitable: HANDLE,
    pub w: u32,
    pub h: u32,
    pub msaa: u32,
    back: ID3D11Texture2D,
    pub back_rtv: ID3D11RenderTargetView,
    pub msaa_tex: Option<ID3D11Texture2D>,
    pub msaa_rtv: Option<ID3D11RenderTargetView>,
    pub adapter_name: String,
}

impl Gfx {
    pub fn new(hwnd: HWND, w: u32, h: u32, msaa: u32) -> Result<Self> {
        unsafe {
            let mut dev = None;
            let mut ctx = None;
            D3D11CreateDevice(
                None::<&IDXGIAdapter>,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut dev),
                None,
                Some(&mut ctx),
            )?;
            let dev = dev.unwrap();
            let ctx = ctx.unwrap();
            let dxgi_dev: IDXGIDevice = dev.cast()?;
            let adapter = dxgi_dev.GetAdapter()?;
            let desc = adapter.GetDesc()?;
            let adapter_name = String::from_utf16_lossy(
                &desc.Description[..desc.Description.iter().position(|&c| c == 0).unwrap_or(128)],
            );
            let factory: IDXGIFactory2 = adapter.GetParent()?;
            let sd = DXGI_SWAP_CHAIN_DESC1 {
                Width: w,
                Height: h,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                Scaling: DXGI_SCALING_NONE,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                Flags: DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32,
                ..Default::default()
            };
            let sc1 = factory.CreateSwapChainForHwnd(&dev, hwnd, &sd, None, None)?;
            let sc: IDXGISwapChain2 = sc1.cast()?;
            sc.SetMaximumFrameLatency(1)?;
            let waitable = sc.GetFrameLatencyWaitableObject();
            let back: ID3D11Texture2D = sc.GetBuffer(0)?;
            let mut back_rtv = None;
            dev.CreateRenderTargetView(&back, None, Some(&mut back_rtv))?;
            let (msaa_tex, msaa_rtv) = if msaa > 1 {
                let td = D3D11_TEXTURE2D_DESC {
                    Width: w,
                    Height: h,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: msaa, Quality: 0 },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                    ..Default::default()
                };
                let mut t = None;
                dev.CreateTexture2D(&td, None, Some(&mut t))?;
                let t = t.unwrap();
                let mut r = None;
                dev.CreateRenderTargetView(&t, None, Some(&mut r))?;
                (Some(t), r)
            } else {
                (None, None)
            };
            Ok(Self {
                hwnd,
                dev,
                ctx,
                sc,
                waitable,
                w,
                h,
                msaa,
                back,
                back_rtv: back_rtv.unwrap(),
                msaa_tex,
                msaa_rtv,
                adapter_name,
            })
        }
    }

    /// Render target to draw into (MSAA when enabled).
    pub fn target(&self) -> &ID3D11RenderTargetView {
        self.msaa_rtv.as_ref().unwrap_or(&self.back_rtv)
    }

    pub fn bind_target(&self) {
        unsafe {
            self.ctx.OMSetRenderTargets(Some(&[Some(self.target().clone())]), None);
            let vp = D3D11_VIEWPORT {
                Width: self.w as f32,
                Height: self.h as f32,
                MaxDepth: 1.0,
                ..Default::default()
            };
            self.ctx.RSSetViewports(Some(&[vp]));
        }
    }

    pub fn clear(&self, rgba: [f32; 4]) {
        unsafe { self.ctx.ClearRenderTargetView(self.target(), &rgba) };
    }

    pub fn resolve(&self) {
        if let Some(t) = &self.msaa_tex {
            unsafe { self.ctx.ResolveSubresource(&self.back, 0, t, 0, DXGI_FORMAT_B8G8R8A8_UNORM) };
        }
    }

    pub fn present(&self, sync: u32) -> Result<()> {
        unsafe { self.sc.Present(sync, DXGI_PRESENT(0)).ok() }
    }

    pub fn wait_frame(&self) {
        unsafe { WaitForSingleObjectEx(self.waitable, 100, true) };
    }

    pub fn back_texture(&self) -> &ID3D11Texture2D {
        &self.back
    }
}

pub fn compile(src: &str, entry: &str, target: &str) -> Result<ID3DBlob> {
    let mut blob = None;
    let mut err = None;
    let e = std::ffi::CString::new(entry).unwrap();
    let t = std::ffi::CString::new(target).unwrap();
    let r = unsafe {
        D3DCompile(
            src.as_ptr() as _,
            src.len(),
            None,
            None,
            None,
            PCSTR(e.as_ptr() as _),
            PCSTR(t.as_ptr() as _),
            D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut blob,
            Some(&mut err),
        )
    };
    if let Err(e) = r {
        if let Some(err) = err {
            let msg = unsafe {
                std::slice::from_raw_parts(err.GetBufferPointer() as *const u8, err.GetBufferSize())
            };
            eprintln!("HLSL error: {}", String::from_utf8_lossy(msg));
        }
        return Err(e);
    }
    Ok(blob.unwrap())
}

pub fn blob_bytes(b: &ID3DBlob) -> &[u8] {
    unsafe { std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize()) }
}

pub fn topology_triangles(ctx: &ID3D11DeviceContext) {
    unsafe { ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST) };
}
