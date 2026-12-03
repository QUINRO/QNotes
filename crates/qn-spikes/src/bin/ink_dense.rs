//! S3 + S1 (baseline): dense page of vector strokes drawn as GPU meshes.
//!
//! * Builds `--strokes` ribbon meshes (default 10 000 x 100 points = 1M points).
//! * One vertex/index buffer, split into per-page chunks that are frustum-culled.
//! * 4x MSAA render target resolved into a flip-model, frame-latency-waitable swap chain.
//! * `--bench SECS` replays a scripted pan + zoom and prints CPU/GPU/interval stats.
//! * Interactive mode: left-drag draws wet ink, right-drag pans, wheel zooms.
//!   Pointer-event-to-Present latency is printed on exit (`PerformanceCount` of the event
//!   versus QPC after Present returns). `--immediate` presents straight from the input handler.

use qn_spikes::{gfx::*, stats::Samples};
use std::mem::size_of;
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
        Graphics::{
            Direct3D11::*,
            Dxgi::Common::{DXGI_FORMAT_R32G32_FLOAT, DXGI_FORMAT_R32_UINT, DXGI_FORMAT_R8G8B8A8_UNORM},
        },
        Graphics::Gdi::ScreenToClient,
        System::Threading::INFINITE,
        UI::{
            Input::Pointer::*,
            WindowsAndMessaging::*,
        },
    },
    core::{PCSTR, w},
};

#[repr(C)]
#[derive(Clone, Copy)]
struct Vertex {
    x: f32,
    y: f32,
    rgba: u32,
}

const SHADER: &str = r#"
cbuffer C : register(b0) { float4 a; float4 b; };
struct VI { float2 p : POSITION; float4 c : COLOR; };
struct VO { float4 p : SV_Position; float4 c : COLOR; };
VO vs(VI i) {
    VO o;
    float2 px = i.p * a.x + a.yz;
    o.p = float4(px.x / b.x * 2 - 1, 1 - px.y / b.y * 2, 0, 1);
    o.c = i.c;
    return o;
}
float4 ps(VO i) : SV_Target { return i.c; }
"#;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 40) as f32) / (1u64 << 24) as f32
    }
}

const PAGE_W: f32 = 1200.0;
const PAGE_H: f32 = 1600.0;
const PAGE_GAP: f32 = 60.0;

struct Chunk {
    first_index: u32,
    index_count: u32,
    // document-space bounds
    y0: f32,
    y1: f32,
}

struct Scene {
    verts: Vec<Vertex>,
    indices: Vec<u32>,
    chunks: Vec<Chunk>,
    page_quads: Vec<Vertex>,
}

fn ribbon(pts: &[(f32, f32, f32)], rgba: u32, verts: &mut Vec<Vertex>, indices: &mut Vec<u32>) {
    let base = verts.len() as u32;
    for i in 0..pts.len() {
        let (x, y, p) = pts[i];
        let (px, py, _) = pts[i.saturating_sub(1)];
        let (nx, ny, _) = pts[(i + 1).min(pts.len() - 1)];
        let (dx, dy) = (nx - px, ny - py);
        let len = (dx * dx + dy * dy).sqrt().max(1e-4);
        let (ux, uy) = (-dy / len, dx / len);
        let half = 0.5 * (0.6 + 2.2 * p);
        verts.push(Vertex { x: x + ux * half, y: y + uy * half, rgba });
        verts.push(Vertex { x: x - ux * half, y: y - uy * half, rgba });
    }
    for i in 0..pts.len() as u32 - 1 {
        let a = base + i * 2;
        indices.extend_from_slice(&[a, a + 1, a + 2, a + 1, a + 3, a + 2]);
    }
}

fn build_scene(strokes: usize, pts_per_stroke: usize) -> Scene {
    let per_page = 1000usize;
    let pages = strokes.div_ceil(per_page);
    let mut rng = Rng(0x9E3779B97F4A7C15);
    let mut verts = Vec::with_capacity(strokes * pts_per_stroke * 2);
    let mut indices = Vec::with_capacity(strokes * pts_per_stroke * 6);
    let mut chunks = Vec::new();
    let mut page_quads = Vec::new();
    let mut made = 0usize;
    for page in 0..pages {
        let y_off = page as f32 * (PAGE_H + PAGE_GAP);
        let first_index = indices.len() as u32;
        let paper = 0xFFFFFFFFu32;
        let (x0, x1, y0, y1) = (0.0, PAGE_W, y_off, y_off + PAGE_H);
        for (x, y) in [(x0, y0), (x1, y0), (x0, y1), (x1, y0), (x1, y1), (x0, y1)] {
            page_quads.push(Vertex { x, y, rgba: paper });
        }
        for _ in 0..per_page.min(strokes - made) {
            let mut x = 40.0 + rng.next() * (PAGE_W - 80.0);
            let mut y = y_off + 40.0 + rng.next() * (PAGE_H - 80.0);
            let mut ang = rng.next() * std::f32::consts::TAU;
            let mut pts = Vec::with_capacity(pts_per_stroke);
            for i in 0..pts_per_stroke {
                ang += (rng.next() - 0.5) * 0.45;
                x = (x + ang.cos() * 1.6).clamp(5.0, PAGE_W - 5.0);
                y = (y + ang.sin() * 1.6).clamp(y_off + 5.0, y_off + PAGE_H - 5.0);
                let t = i as f32 / (pts_per_stroke - 1) as f32;
                pts.push((x, y, (t * std::f32::consts::PI).sin().max(0.15)));
            }
            let shade = (rng.next() * 60.0) as u32;
            let rgba = shade | (shade << 8) | ((60 + shade) << 16) | (0xFF << 24);
            ribbon(&pts, rgba, &mut verts, &mut indices);
            made += 1;
        }
        chunks.push(Chunk { first_index, index_count: indices.len() as u32 - first_index, y0: y_off, y1: y_off + PAGE_H });
    }
    Scene { verts, indices, chunks, page_quads }
}

struct Args {
    strokes: usize,
    pts: usize,
    w: u32,
    h: u32,
    msaa: u32,
    bench: f64,
    immediate: bool,
    no_cull: bool,
    no_wait: bool,
    inject: f64,
    sync: u32,
}

fn parse_args() -> Args {
    let mut a = Args { strokes: 10_000, pts: 100, w: 1920, h: 1080, msaa: 4, bench: 0.0, immediate: false, no_cull: false, no_wait: false, inject: 0.0, sync: 1 };
    let v: Vec<String> = std::env::args().collect();
    let mut i = 1;
    while i < v.len() {
        let next = |i: usize| v.get(i + 1).cloned().unwrap_or_default();
        match v[i].as_str() {
            "--strokes" => { a.strokes = next(i).parse().unwrap(); i += 1; }
            "--pts" => { a.pts = next(i).parse().unwrap(); i += 1; }
            "--w" => { a.w = next(i).parse().unwrap(); i += 1; }
            "--h" => { a.h = next(i).parse().unwrap(); i += 1; }
            "--msaa" => { a.msaa = next(i).parse().unwrap(); i += 1; }
            "--bench" => { a.bench = next(i).parse().unwrap(); i += 1; }
            "--immediate" => a.immediate = true,
            "--no-cull" => a.no_cull = true,
            "--no-wait" => a.no_wait = true,
            "--inject" => { a.inject = next(i).parse().unwrap(); i += 1; }
            "--sync" => { a.sync = next(i).parse().unwrap(); i += 1; }
            _ => {}
        }
        i += 1;
    }
    a
}

const WET_CAP: usize = 600_000;
static POINTER_MSGS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static MOUSE_MSGS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

struct App {
    g: Gfx,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    layout: ID3D11InputLayout,
    cb: ID3D11Buffer,
    vb: ID3D11Buffer,
    ib: ID3D11Buffer,
    page_vb: ID3D11Buffer,
    wet_vb: ID3D11Buffer,
    rs: ID3D11RasterizerState,
    scene: Scene,
    gpu: GpuTimer,
    gpu_ms: Vec<f64>,
    // camera
    zoom: f32,
    pan: (f32, f32),
    // wet ink
    wet_pts: Vec<(f32, f32, f32)>,
    wet_verts: usize,
    wet_uploaded: usize,
    drawing: bool,
    panning: Option<(i32, i32)>,
    // latency
    pending_inputs: Vec<u64>,
    latency: Samples,
    dirty: bool,
    no_cull: bool,
    drawn_chunks: usize,
}

fn make_buffer(dev: &ID3D11Device, bytes: usize, bind: D3D11_BIND_FLAG, data: Option<*const std::ffi::c_void>, dynamic: bool) -> windows::core::Result<ID3D11Buffer> {
    let desc = D3D11_BUFFER_DESC {
        ByteWidth: bytes as u32,
        Usage: if dynamic { D3D11_USAGE_DYNAMIC } else { D3D11_USAGE_DEFAULT },
        BindFlags: bind.0 as u32,
        CPUAccessFlags: if dynamic { D3D11_CPU_ACCESS_WRITE.0 as u32 } else { 0 },
        ..Default::default()
    };
    let init = data.map(|p| D3D11_SUBRESOURCE_DATA { pSysMem: p, ..Default::default() });
    let mut b = None;
    unsafe { dev.CreateBuffer(&desc, init.as_ref().map(|i| i as *const _), Some(&mut b))? };
    Ok(b.unwrap())
}

impl App {
    fn new(hwnd: HWND, args: &Args) -> windows::core::Result<Self> {
        let g = Gfx::new(hwnd, args.w, args.h, args.msaa)?;
        println!("adapter: {}", g.adapter_name);
        let t0 = qpc();
        let scene = build_scene(args.strokes, args.pts);
        println!(
            "scene: {} strokes, {} pts, {} verts, {} indices, {} pages, built in {:.0} ms ({:.1} MB vb + {:.1} MB ib)",
            args.strokes,
            args.strokes * args.pts,
            scene.verts.len(),
            scene.indices.len(),
            scene.chunks.len(),
            qpc_to_ms(qpc() - t0),
            (scene.verts.len() * size_of::<Vertex>()) as f64 / 1e6,
            (scene.indices.len() * 4) as f64 / 1e6
        );
        let vsb = compile(SHADER, "vs", "vs_5_0")?;
        let psb = compile(SHADER, "ps", "ps_5_0")?;
        let (mut vs, mut ps) = (None, None);
        unsafe {
            g.dev.CreateVertexShader(blob_bytes(&vsb), None, Some(&mut vs))?;
            g.dev.CreatePixelShader(blob_bytes(&psb), None, Some(&mut ps))?;
        }
        let elems = [
            D3D11_INPUT_ELEMENT_DESC {
                SemanticName: PCSTR(b"POSITION\0".as_ptr()),
                Format: DXGI_FORMAT_R32G32_FLOAT,
                InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
                ..Default::default()
            },
            D3D11_INPUT_ELEMENT_DESC {
                SemanticName: PCSTR(b"COLOR\0".as_ptr()),
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                AlignedByteOffset: 8,
                InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
                ..Default::default()
            },
        ];
        let mut layout = None;
        unsafe { g.dev.CreateInputLayout(&elems, blob_bytes(&vsb), Some(&mut layout))? };
        let cb = make_buffer(&g.dev, 32, D3D11_BIND_CONSTANT_BUFFER, None, true)?;
        let vb = make_buffer(&g.dev, scene.verts.len() * size_of::<Vertex>(), D3D11_BIND_VERTEX_BUFFER, Some(scene.verts.as_ptr() as _), false)?;
        let ib = make_buffer(&g.dev, scene.indices.len() * 4, D3D11_BIND_INDEX_BUFFER, Some(scene.indices.as_ptr() as _), false)?;
        let page_vb = make_buffer(&g.dev, scene.page_quads.len() * size_of::<Vertex>(), D3D11_BIND_VERTEX_BUFFER, Some(scene.page_quads.as_ptr() as _), false)?;
        let wet_vb = make_buffer(&g.dev, WET_CAP * size_of::<Vertex>(), D3D11_BIND_VERTEX_BUFFER, None, true)?;
        let rd = D3D11_RASTERIZER_DESC {
            FillMode: D3D11_FILL_SOLID,
            CullMode: D3D11_CULL_NONE,
            DepthClipEnable: true.into(),
            MultisampleEnable: true.into(),
            ..Default::default()
        };
        let mut rs = None;
        unsafe { g.dev.CreateRasterizerState(&rd, Some(&mut rs))? };
        let gpu = GpuTimer::new(&g.dev)?;
        Ok(Self {
            g,
            vs: vs.unwrap(),
            ps: ps.unwrap(),
            layout: layout.unwrap(),
            cb,
            vb,
            ib,
            page_vb,
            wet_vb,
            rs: rs.unwrap(),
            scene,
            gpu,
            gpu_ms: Vec::new(),
            zoom: 0.6,
            pan: (40.0, 40.0),
            wet_pts: Vec::new(),
            wet_verts: 0,
            wet_uploaded: 0,
            drawing: false,
            panning: None,
            pending_inputs: Vec::new(),
            latency: Samples::default(),
            dirty: true,
            no_cull: args.no_cull,
            drawn_chunks: 0,
        })
    }

    fn set_camera(&self) {
        let data = [self.zoom, self.pan.0, self.pan.1, 0.0, self.g.w as f32, self.g.h as f32, 0.0, 0.0];
        unsafe {
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            if self.g.ctx.Map(&self.cb, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut m)).is_ok() {
                std::ptr::copy_nonoverlapping(data.as_ptr(), m.pData as *mut f32, 8);
                self.g.ctx.Unmap(&self.cb, 0);
            }
        }
    }

    fn render(&mut self) {
        let ctx = self.g.ctx.clone();
        self.gpu.begin(&ctx);
        self.g.bind_target();
        self.g.clear([0.82, 0.83, 0.86, 1.0]);
        self.set_camera();
        let stride = size_of::<Vertex>() as u32;
        unsafe {
            ctx.IASetInputLayout(&self.layout);
            topology_triangles(&ctx);
            ctx.VSSetShader(&self.vs, None);
            ctx.PSSetShader(&self.ps, None);
            ctx.VSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
            ctx.RSSetState(&self.rs);
            // paper
            ctx.IASetVertexBuffers(0, 1, Some(&Some(self.page_vb.clone())), Some(&stride), Some(&0));
            for (i, c) in self.scene.chunks.iter().enumerate() {
                if self.visible(c) {
                    ctx.Draw(6, (i * 6) as u32);
                }
            }
            // dry ink
            ctx.IASetVertexBuffers(0, 1, Some(&Some(self.vb.clone())), Some(&stride), Some(&0));
            ctx.IASetIndexBuffer(&self.ib, DXGI_FORMAT_R32_UINT, 0);
        }
        let mut drawn = 0;
        for c in &self.scene.chunks {
            if self.visible(c) {
                unsafe { ctx.DrawIndexed(c.index_count, c.first_index, 0) };
                drawn += 1;
            }
        }
        self.drawn_chunks = drawn;
        // wet ink
        if self.wet_verts > 0 {
            unsafe {
                ctx.IASetVertexBuffers(0, 1, Some(&Some(self.wet_vb.clone())), Some(&stride), Some(&0));
                ctx.Draw(self.wet_verts as u32, 0);
            }
        }
        self.g.resolve();
        self.gpu.end(&ctx);
        self.gpu.collect(&ctx, &mut self.gpu_ms);
    }

    fn visible(&self, c: &Chunk) -> bool {
        if self.no_cull {
            return true;
        }
        let top = c.y0 * self.zoom + self.pan.1;
        let bottom = c.y1 * self.zoom + self.pan.1;
        let left = self.pan.0;
        let right = PAGE_W * self.zoom + self.pan.0;
        bottom >= 0.0 && top <= self.g.h as f32 && right >= 0.0 && left <= self.g.w as f32
    }

    // ---- wet ink ----
    fn wet_begin(&mut self) {
        self.wet_pts.clear();
        self.wet_verts = 0;
        self.wet_uploaded = 0;
    }

    fn wet_add(&mut self, px: f32, py: f32, pressure: f32) {
        let doc = ((px - self.pan.0) / self.zoom, (py - self.pan.1) / self.zoom);
        self.wet_pts.push((doc.0, doc.1, pressure));
        let n = self.wet_pts.len();
        if n < 2 || self.wet_verts + 6 > WET_CAP {
            return;
        }
        let (a, b) = (self.wet_pts[n - 2], self.wet_pts[n - 1]);
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len = (dx * dx + dy * dy).sqrt().max(1e-4);
        let (ux, uy) = (-dy / len, dx / len);
        let (ha, hb) = (0.5 * (0.6 + 2.2 * a.2) * 2.0, 0.5 * (0.6 + 2.2 * b.2) * 2.0);
        let c = 0xFF000000u32 | 0x00A04020;
        let v = |x: f32, y: f32| Vertex { x, y, rgba: c };
        let quad = [
            v(a.0 + ux * ha, a.1 + uy * ha),
            v(a.0 - ux * ha, a.1 - uy * ha),
            v(b.0 + ux * hb, b.1 + uy * hb),
            v(a.0 - ux * ha, a.1 - uy * ha),
            v(b.0 - ux * hb, b.1 - uy * hb),
            v(b.0 + ux * hb, b.1 + uy * hb),
        ];
        // incremental upload: only the new 6 vertices, NO_OVERWRITE after the first map
        unsafe {
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            let mode = if self.wet_uploaded == 0 { D3D11_MAP_WRITE_DISCARD } else { D3D11_MAP_WRITE_NO_OVERWRITE };
            if self.g.ctx.Map(&self.wet_vb, 0, mode, 0, Some(&mut m)).is_ok() {
                let dst = (m.pData as *mut Vertex).add(self.wet_verts);
                std::ptr::copy_nonoverlapping(quad.as_ptr(), dst, 6);
                self.g.ctx.Unmap(&self.wet_vb, 0);
                self.wet_verts += 6;
                self.wet_uploaded = self.wet_verts;
            }
        }
    }

    fn client(&self, p: POINT) -> (f32, f32) {
        let mut p = p;
        unsafe { let _ = ScreenToClient(self.g.hwnd, &mut p); }
        (p.x as f32, p.y as f32)
    }

    fn pointer(&mut self, id: u32, kind: u32) {
        POINTER_MSGS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        unsafe {
            let mut count = 0u32;
            if GetPointerInfoHistory(id, &mut count, None).is_err() || count == 0 {
                return;
            }
            let mut hist = vec![POINTER_INFO::default(); count.min(64) as usize];
            count = hist.len() as u32;
            if GetPointerInfoHistory(id, &mut count, Some(hist.as_mut_ptr())).is_err() {
                return;
            }
            let pen = hist[0].pointerType == PT_PEN;
            let mut pen_hist = vec![POINTER_PEN_INFO::default(); hist.len()];
            let mut pc = count;
            let have_pen = pen && GetPointerPenInfoHistory(id, &mut pc, Some(pen_hist.as_mut_ptr())).is_ok();
            // history is newest-first; replay oldest-first
            for (idx, info) in hist.iter().enumerate().rev() {
                let flags = info.pointerFlags;
                let first = flags.contains(POINTER_FLAG_FIRSTBUTTON);
                let second = flags.contains(POINTER_FLAG_SECONDBUTTON);
                let (x, y) = self.client(info.ptPixelLocation);
                let pressure = if have_pen { (pen_hist[idx].pressure as f32 / 1024.0).clamp(0.0, 1.0) } else { 0.6 };
                match kind {
                    WM_POINTERDOWN => {
                        if second {
                            self.panning = Some((x as i32, y as i32));
                        } else if first {
                            self.drawing = true;
                            self.wet_begin();
                        }
                    }
                    WM_POINTERUPDATE => {
                        if second && let Some((lx, ly)) = self.panning {
                            self.pan.0 += x - lx as f32;
                            self.pan.1 += y - ly as f32;
                            self.panning = Some((x as i32, y as i32));
                            self.dirty = true;
                        }
                    }
                    _ => {}
                }
                if self.drawing && (first || pen && flags.contains(POINTER_FLAG_INCONTACT)) {
                    self.wet_add(x, y, pressure);
                    self.pending_inputs.push(info.PerformanceCount);
                    self.dirty = true;
                }
                if kind == WM_POINTERUP {
                    self.drawing = false;
                    self.panning = None;
                }
            }
        }
    }

    fn present_and_measure(&mut self, sync: u32) {
        let _ = self.g.present(sync);
        let now = qpc();
        for t in self.pending_inputs.drain(..) {
            self.latency.push(qpc_to_ms(now - t as i64));
        }
    }
}

impl Handler for App {
    fn message(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        if msg == WM_MOUSEMOVE || msg == WM_LBUTTONDOWN { MOUSE_MSGS.fetch_add(1, std::sync::atomic::Ordering::Relaxed); }
        let id = (wp.0 & 0xFFFF) as u32;
        match msg {
            WM_POINTERDOWN | WM_POINTERUPDATE | WM_POINTERUP => {
                self.pointer(id, msg);
                Some(LRESULT(0))
            }
            WM_POINTERWHEEL => {
                let delta = ((wp.0 >> 16) as i16) as f32 / 120.0;
                let mut p = POINT { x: (lp.0 & 0xFFFF) as i16 as i32, y: ((lp.0 >> 16) & 0xFFFF) as i16 as i32 };
                unsafe { let _ = ScreenToClient(hwnd, &mut p); }
                let f = 1.15f32.powf(delta);
                let nz = (self.zoom * f).clamp(0.05, 12.0);
                let k = nz / self.zoom;
                self.pan.0 = p.x as f32 - (p.x as f32 - self.pan.0) * k;
                self.pan.1 = p.y as f32 - (p.y as f32 - self.pan.1) * k;
                self.zoom = nz;
                self.dirty = true;
                Some(LRESULT(0))
            }
            WM_KEYDOWN if wp.0 == 0x1B => {
                unsafe { let _ = DestroyWindow(hwnd); }
                Some(LRESULT(0))
            }
            _ => None,
        }
    }
}

fn main() -> windows::core::Result<()> {
    let args = parse_args();
    let hwnd = create_window(w!("QNotes S3 dense ink"), args.w as i32, args.h as i32)?;
    unsafe { let _ = SetForegroundWindow(hwnd); let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE); }
    unsafe { let mut r = windows::Win32::Foundation::RECT::default(); let _ = GetWindowRect(hwnd, &mut r); println!("window rect {},{} - {},{}  screen {}x{}", r.left, r.top, r.right, r.bottom, GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)); }
    let mut app = Box::new(App::new(hwnd, &args)?);
    set_handler(&mut *app as *mut App as *mut dyn Handler);

    let mut frame_cpu = Samples::default();
    let mut interval = Samples::default();
    let mut stop_at = f64::MAX;
    if args.inject > 0.0 {
        let mut c = POINT { x: args.w as i32 / 2, y: args.h as i32 / 2 };
        unsafe { let _ = windows::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut c); }
        let _ = if std::env::var("QN_PEN_INJECT").is_ok() { spawn_injector(c.x, c.y, args.w as f32 * 0.3, args.inject) } else { spawn_mouse_injector(c.x, c.y, args.w as f32 * 0.3, args.inject) };
        stop_at = args.inject + 1.5;
    }
    let start = qpc();
    let mut last_frame = start;
    let mut frames = 0u32;

    'outer: loop {
        if qpc_to_ms(qpc() - start) / 1000.0 > stop_at {
            break;
        }
        if args.bench > 0.0 {
            // scripted camera: zoom wobble + vertical flick, vsynced like the real app
            let t = qpc_to_ms(qpc() - start) / 1000.0;
            if t > args.bench {
                break;
            }
            let z = 0.5 * (1.0 + 0.9 * (t * 0.8).sin()) * 1.4 + 0.15;
            app.zoom = z as f32;
            app.pan = (-(200.0 * (t * 0.5).sin()) as f32 + 40.0, -(t * 900.0 % 12000.0) as f32 * z as f32);
        }
        if args.immediate && args.bench == 0.0 {
            unsafe {
                windows::Win32::UI::WindowsAndMessaging::MsgWaitForMultipleObjectsEx(
                    None,
                    INFINITE,
                    QS_ALLINPUT,
                    MWMO_INPUTAVAILABLE,
                );
            }
            if !pump() {
                break 'outer;
            }
            if app.dirty {
                app.render();
                app.present_and_measure(0);
                app.dirty = false;
            }
            continue;
        }
        if !args.no_wait {
            app.g.wait_frame();
        }
        let t0 = qpc();
        if !pump() {
            break;
        }
        app.render();
        app.present_and_measure(args.sync);
        let t1 = qpc();
        frames += 1;
        if frames > 30 {
            frame_cpu.push(qpc_to_ms(t1 - t0));
            interval.push(qpc_to_ms(t0 - last_frame));
        }
        last_frame = t0;
    }
    let dur = qpc_to_ms(qpc() - start) / 1000.0;
    println!("--- results ({} frames in {:.1}s, {:.1} fps avg) ---", frames, dur, frames as f64 / dur);
    println!("{}", frame_cpu.summary("cpu frame (wait excluded)"));
    println!("{}", interval.summary("frame interval"));
    let mut gpu = Samples::default();
    gpu.0 = app.gpu_ms.iter().skip(30).cloned().collect();
    println!("{}", gpu.summary("gpu time"));
    println!("intervals > 8.33ms: {}  > 16.7ms: {}  > 33ms: {}", interval.count_over(8.34), interval.count_over(16.8), interval.count_over(33.4));
    println!("chunks drawn in last frame: {}/{}", app.drawn_chunks, app.scene.chunks.len());
    println!("pointer messages received: {} (legacy mouse msgs {})", POINTER_MSGS.load(std::sync::atomic::Ordering::Relaxed), MOUSE_MSGS.load(std::sync::atomic::Ordering::Relaxed));
    if !app.latency.is_empty() {
        println!("{}", app.latency.summary("pointer event -> Present returned"));
    }
    Ok(())
}

/// Drives a synthetic pen around a circle at 240 Hz so latency can be measured without hardware.
/// The system stamps `PerformanceCount` when it creates each pointer message.
fn spawn_injector(cx: i32, cy: i32, radius: f32, secs: f64) -> std::thread::JoinHandle<()> {
    use windows::Win32::UI::Controls::{CreateSyntheticPointerDevice, POINTER_FEEDBACK_NONE, POINTER_TYPE_INFO, POINTER_TYPE_INFO_0};
    std::thread::spawn(move || unsafe {
        std::thread::sleep(std::time::Duration::from_millis(800));
        let dev = match CreateSyntheticPointerDevice(PT_PEN, 1, POINTER_FEEDBACK_NONE) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("CreateSyntheticPointerDevice failed: {e}");
                return;
            }
        };
        let mk = |x: i32, y: i32, flags: POINTER_FLAGS| {
            let mut pen = POINTER_PEN_INFO::default();
            pen.pointerInfo.pointerType = PT_PEN;
            pen.pointerInfo.pointerId = 0;
            pen.pointerInfo.pointerFlags = flags;
            pen.pointerInfo.ptPixelLocation = POINT { x, y };
            pen.penMask = PEN_MASK_PRESSURE;
            pen.pressure = 600;
            POINTER_TYPE_INFO { r#type: PT_PEN, Anonymous: POINTER_TYPE_INFO_0 { penInfo: pen } }
        };
        let hz = 240.0;
        let t0 = qpc();
        let mut n = 0u64;
        let contact = POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT | POINTER_FLAG_FIRSTBUTTON;
        let pos = |t: f64| {
            let a = t * 6.0;
            (cx + (radius * a.cos() as f32) as i32, cy + (radius * 0.6 * a.sin() as f32) as i32)
        };
        let (x, y) = pos(0.0);
        match InjectSyntheticPointerInput(dev, &[mk(x, y, contact | POINTER_FLAG_NEW | POINTER_FLAG_DOWN)]) { Ok(()) => println!("inject down ok at {x},{y}"), Err(e) => println!("inject down failed: {e}") }
        loop {
            let t = qpc_to_ms(qpc() - t0) / 1000.0;
            if t > secs {
                break;
            }
            let due = n as f64 / hz;
            if t < due {
                std::hint::spin_loop();
                continue;
            }
            n += 1;
            let (x, y) = pos(t);
            let _ = InjectSyntheticPointerInput(dev, &[mk(x, y, contact | POINTER_FLAG_UPDATE)]);
        }
        let (x, y) = pos(secs);
        let _ = InjectSyntheticPointerInput(dev, &[mk(x, y, POINTER_FLAG_INRANGE | POINTER_FLAG_UP)]);
        println!("injector: {n} samples sent");
    })
}

/// Same circle, driven through SendInput (mouse). EnableMouseInPointer turns it into WM_POINTER
/// messages carrying a system-stamped `PerformanceCount`. This moves the real cursor for a few seconds.
fn spawn_mouse_injector(cx: i32, cy: i32, radius: f32, secs: f64) -> std::thread::JoinHandle<()> {
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    std::thread::spawn(move || unsafe {
        std::thread::sleep(std::time::Duration::from_millis(800));
        let sw = GetSystemMetrics(SM_CXSCREEN) as f32;
        let sh = GetSystemMetrics(SM_CYSCREEN) as f32;
        let send = |x: i32, y: i32, flags: MOUSE_EVENT_FLAGS| {
            let input = INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: (x as f32 / (sw - 1.0) * 65535.0) as i32,
                        dy: (y as f32 / (sh - 1.0) * 65535.0) as i32,
                        dwFlags: flags | MOUSEEVENTF_ABSOLUTE,
                        ..Default::default()
                    },
                },
            };
            SendInput(&[input], size_of::<INPUT>() as i32);
        };
        let pos = |t: f64| {
            let a = t * 6.0;
            (cx + (radius * a.cos() as f32) as i32, cy + (radius * 0.6 * a.sin() as f32) as i32)
        };
        let (x, y) = pos(0.0);
        send(x, y, MOUSEEVENTF_MOVE);
        std::thread::sleep(std::time::Duration::from_millis(50));
        send(x, y, MOUSEEVENTF_LEFTDOWN);
        let t0 = qpc();
        let mut n = 0u64;
        loop {
            let t = qpc_to_ms(qpc() - t0) / 1000.0;
            if t > secs {
                break;
            }
            if t < n as f64 / 240.0 {
                std::hint::spin_loop();
                continue;
            }
            n += 1;
            let (x, y) = pos(t);
            send(x, y, MOUSEEVENTF_MOVE);
        }
        send(0, 0, MOUSEEVENTF_LEFTUP);
        println!("mouse injector: {n} moves sent");
    })
}
