//! S2: Liquid Glass shader cost and look.
//!
//! content pass -> per-glass-region dual-Kawase blur chain (3 down, 2 up, scissored to each region)
//! -> composite: SDF squircle mask, edge lensing (refraction along the SDF normal), chromatic
//! dispersion, adaptive tint, specular rim. Prints GPU time for the content pass and the glass
//! pass separately. `--shot out.png` saves a frame for visual review.

use qn_spikes::{gfx::*, stats::Samples};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::{
            Direct3D11::*,
            Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
        },
        UI::WindowsAndMessaging::*,
    },
    core::{Interface, w},
};

const SHADER: &str = r#"
cbuffer C : register(b0) {
    float4 c0; // res.xy, invSrc.xy
    float4 c1; // invDst.xy, 0, 0
    float4 c2; // rect x,y,w,h (px)
    float4 c3; // radius, rimWidth, refractPx, mode
};
Texture2D tex : register(t0);
SamplerState lin : register(s0);

struct VO { float4 p : SV_Position; };
VO vs(uint id : SV_VertexID) {
    float2 uv = float2((id << 1) & 2, id & 2);
    VO o; o.p = float4(uv * float2(2, -2) + float2(-1, 1), 0, 1); return o;
}

float4 ps_content(VO i) : SV_Target {
    float2 p = i.p.xy; float2 uv = p / c0.xy;
    float3 c = 0.5 + 0.5 * cos(6.28318 * (uv.xyx * float3(2.0, 3.0, 5.0) + float3(0.0, 0.33, 0.67)));
    float stripes = step(0.5, frac((p.x + p.y) / 22.0));
    c = lerp(c, c * 0.3 + 0.08, stripes * 0.55);
    float grid = step(0.94, frac(p.x / 40.0)) + step(0.94, frac(p.y / 40.0));
    c = lerp(c, float3(0.05, 0.05, 0.08), saturate(grid) * 0.8);
    return float4(c, 1);
}

float4 ps_down(VO i) : SV_Target {
    float2 uv = i.p.xy * c1.xy; float2 h = 0.5 * c0.zw;
    float4 s = tex.Sample(lin, uv) * 4;
    s += tex.Sample(lin, uv + float2(-h.x, -h.y));
    s += tex.Sample(lin, uv + float2( h.x, -h.y));
    s += tex.Sample(lin, uv + float2(-h.x,  h.y));
    s += tex.Sample(lin, uv + float2( h.x,  h.y));
    return s / 8;
}

float4 ps_up(VO i) : SV_Target {
    float2 uv = i.p.xy * c1.xy; float2 h = 0.5 * c0.zw;
    float4 s = tex.Sample(lin, uv + float2(-h.x * 2, 0));
    s += tex.Sample(lin, uv + float2(-h.x,  h.y)) * 2;
    s += tex.Sample(lin, uv + float2(0,  h.y * 2));
    s += tex.Sample(lin, uv + float2( h.x,  h.y)) * 2;
    s += tex.Sample(lin, uv + float2( h.x * 2, 0));
    s += tex.Sample(lin, uv + float2( h.x, -h.y)) * 2;
    s += tex.Sample(lin, uv + float2(0, -h.y * 2));
    s += tex.Sample(lin, uv + float2(-h.x, -h.y)) * 2;
    return s / 12;
}

// continuous-corner (squircle-ish) rounded box signed distance, negative inside
float sdf(float2 p, float2 center, float2 half, float r) {
    float2 q = abs(p - center) - (half - r);
    float2 m = max(q, 0);
    float n = 3.0;
    float len = pow(pow(m.x, n) + pow(m.y, n), 1.0 / n);
    return len + min(max(q.x, q.y), 0) - r;
}

float4 ps_glass(VO i) : SV_Target {
    float2 p = i.p.xy;
    float2 half = c2.zw * 0.5; float2 center = c2.xy + half;
    float d = sdf(p, center, half, c3.x);
    float mask = saturate(0.5 - d);
    if (mask <= 0) discard;
    float rim = c3.y;
    float t = saturate(-d / rim);                // 0 at the edge, 1 once past the rim band
    float2 n = normalize(float2(ddx(d), ddy(d)) + 1e-5);
    float bend = (1 - t) * (1 - t);              // strongest right at the edge
    float2 off = -n * bend * c3.z;               // lens: pull the backdrop from further inside
    float2 inv = 1.0 / c0.xy;
    float3 col;
    col.r = tex.Sample(lin, (p + off * 1.00) * inv).r;
    col.g = tex.Sample(lin, (p + off * 1.06) * inv).g;
    col.b = tex.Sample(lin, (p + off * 1.12) * inv).b;
    float lum = dot(col, float3(0.299, 0.587, 0.114));
    // adaptive tint: lift dark backdrops, calm bright ones
    float3 tint = lerp(float3(0.92, 0.95, 1.0), float3(0.10, 0.12, 0.16), saturate((lum - 0.55) * 2.5));
    float g = dot(col, float3(0.299, 0.587, 0.114));
    col = lerp(float3(g, g, g), col, 1.35);       // saturation boost
    col = lerp(col, tint, 0.30);
    // specular rim lit from the top-left plus a faint all-round edge line
    float edge = pow(1 - t, 5);
    float lit = saturate(dot(-n, normalize(float2(-0.6, -0.8))));
    col += edge * (0.55 * lit + 0.18);
    // soft inner shadow on the lower edge
    float lo = saturate(dot(-n, float2(0, 1)));
    col *= 1 - 0.22 * pow(1 - t, 3) * lo;
    return float4(saturate(col), mask);
}
"#;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Cb {
    c0: [f32; 4],
    c1: [f32; 4],
    c2: [f32; 4],
    c3: [f32; 4],
}

struct Target {
    tex: ID3D11Texture2D,
    rtv: ID3D11RenderTargetView,
    srv: ID3D11ShaderResourceView,
    w: u32,
    h: u32,
}

fn make_target(dev: &ID3D11Device, w: u32, h: u32) -> windows::core::Result<Target> {
    let td = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        ..Default::default()
    };
    unsafe {
        let mut t = None;
        dev.CreateTexture2D(&td, None, Some(&mut t))?;
        let tex = t.unwrap();
        let (mut r, mut s) = (None, None);
        dev.CreateRenderTargetView(&tex, None, Some(&mut r))?;
        dev.CreateShaderResourceView(&tex, None, Some(&mut s))?;
        Ok(Target { tex, rtv: r.unwrap(), srv: s.unwrap(), w, h })
    }
}

struct Args {
    w: u32,
    h: u32,
    secs: f64,
    shot: Option<String>,
    free: bool,
    regions: usize,
}

struct Quit;
impl Handler for Quit {
    fn message(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, _lp: LPARAM) -> Option<LRESULT> {
        if msg == WM_KEYDOWN && wp.0 == 0x1B {
            unsafe { let _ = DestroyWindow(hwnd); }
            return Some(LRESULT(0));
        }
        None
    }
}

fn main() -> windows::core::Result<()> {
    let mut a = Args { w: 1920, h: 1080, secs: 6.0, shot: None, free: false, regions: 6 };
    let v: Vec<String> = std::env::args().collect();
    let mut i = 1;
    while i < v.len() {
        match v[i].as_str() {
            "--w" => { a.w = v[i + 1].parse().unwrap(); i += 1; }
            "--h" => { a.h = v[i + 1].parse().unwrap(); i += 1; }
            "--secs" => { a.secs = v[i + 1].parse().unwrap(); i += 1; }
            "--shot" => { a.shot = Some(v[i + 1].clone()); i += 1; }
            "--free" => { a.free = true; }
            "--regions" => { a.regions = v[i + 1].parse().unwrap(); i += 1; }
            _ => {}
        }
        i += 1;
    }
    let hwnd = create_window(w!("QNotes S2 glass"), a.w as i32, a.h as i32)?;
    let mut quit = Box::new(Quit);
    set_handler(&mut *quit as *mut Quit as *mut dyn Handler);
    let g = Gfx::new(hwnd, a.w, a.h, 1)?;
    println!("adapter: {}  {}x{}  regions {}", g.adapter_name, a.w, a.h, a.regions);
    let (dev, ctx) = (g.dev.clone(), g.ctx.clone());

    let vsb = compile(SHADER, "vs", "vs_5_0")?;
    let mut vs = None;
    unsafe { dev.CreateVertexShader(blob_bytes(&vsb), None, Some(&mut vs))? };
    let vs = vs.unwrap();
    let mk_ps = |entry: &str| -> windows::core::Result<ID3D11PixelShader> {
        let b = compile(SHADER, entry, "ps_5_0")?;
        let mut p = None;
        unsafe { dev.CreatePixelShader(blob_bytes(&b), None, Some(&mut p))? };
        Ok(p.unwrap())
    };
    let (ps_content, ps_down, ps_up, ps_glass) = (mk_ps("ps_content")?, mk_ps("ps_down")?, mk_ps("ps_up")?, mk_ps("ps_glass")?);

    let cb = {
        let d = D3D11_BUFFER_DESC { ByteWidth: 64, Usage: D3D11_USAGE_DEFAULT, BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32, ..Default::default() };
        let mut b = None;
        unsafe { dev.CreateBuffer(&d, None, Some(&mut b))? };
        b.unwrap()
    };
    let sampler = {
        let d = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            MaxLOD: f32::MAX,
            ..Default::default()
        };
        let mut s = None;
        unsafe { dev.CreateSamplerState(&d, Some(&mut s))? };
        s.unwrap()
    };
    let rs = {
        let d = D3D11_RASTERIZER_DESC { FillMode: D3D11_FILL_SOLID, CullMode: D3D11_CULL_NONE, ScissorEnable: true.into(), DepthClipEnable: true.into(), ..Default::default() };
        let mut r = None;
        unsafe { dev.CreateRasterizerState(&d, Some(&mut r))? };
        r.unwrap()
    };
    let blend_alpha = {
        let mut rt = [D3D11_RENDER_TARGET_BLEND_DESC::default(); 8];
        rt[0] = D3D11_RENDER_TARGET_BLEND_DESC {
            BlendEnable: true.into(),
            SrcBlend: D3D11_BLEND_SRC_ALPHA,
            DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOp: D3D11_BLEND_OP_ADD,
            SrcBlendAlpha: D3D11_BLEND_ONE,
            DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOpAlpha: D3D11_BLEND_OP_ADD,
            RenderTargetWriteMask: 0xF,
        };
        let d = D3D11_BLEND_DESC { RenderTarget: rt, ..Default::default() };
        let mut s = None;
        unsafe { dev.CreateBlendState(&d, Some(&mut s))? };
        s.unwrap()
    };

    let (w, h) = (a.w, a.h);
    let content = make_target(&dev, w, h)?;
    let mut levels = Vec::new();
    for k in 1..=3u32 {
        levels.push(make_target(&dev, (w >> k).max(1), (h >> k).max(1))?);
    }

    // glass regions scaled from a 1920x1080 layout
    let s = w as f32 / 1920.0;
    let all = [
        (560.0, 24.0, 800.0, 60.0, 30.0),   // top toolbar capsule
        (24.0, 110.0, 260.0, 840.0, 32.0),  // sidebar
        (640.0, 96.0, 640.0, 64.0, 28.0),   // tool options strip
        (1500.0, 110.0, 380.0, 300.0, 28.0),// popover
        (860.0, 1000.0, 200.0, 48.0, 24.0), // page indicator
        (1740.0, 960.0, 140.0, 44.0, 22.0), // zoom HUD
    ];
    let regions: Vec<_> = all.iter().take(a.regions).map(|r| (r.0 * s, r.1 * s, r.2 * s, r.3 * s, r.4 * s)).collect();

    let set_cb = |c: Cb| unsafe { ctx.UpdateSubresource(&cb, 0, None, &c as *const _ as *const _, 0, 0) };
    let draw = |ps: &ID3D11PixelShader, rt: &ID3D11RenderTargetView, tw: u32, th: u32, scissor: RECT, src: Option<&ID3D11ShaderResourceView>| unsafe {
        ctx.OMSetRenderTargets(Some(&[Some(rt.clone())]), None);
        ctx.RSSetViewports(Some(&[D3D11_VIEWPORT { Width: tw as f32, Height: th as f32, MaxDepth: 1.0, ..Default::default() }]));
        ctx.RSSetScissorRects(Some(&[scissor]));
        ctx.PSSetShader(ps, None);
        ctx.PSSetShaderResources(0, Some(&[src.cloned()]));
        ctx.Draw(3, 0);
        ctx.PSSetShaderResources(0, Some(&[None]));
    };

    unsafe {
        ctx.IASetInputLayout(None);
        topology_triangles(&ctx);
        ctx.VSSetShader(&vs, None);
        ctx.VSSetConstantBuffers(0, Some(&[Some(cb.clone())]));
        ctx.PSSetConstantBuffers(0, Some(&[Some(cb.clone())]));
        ctx.PSSetSamplers(0, Some(&[Some(sampler.clone())]));
        ctx.RSSetState(&rs);
    }

    let mut t_content = GpuTimer::new(&dev)?;
    let mut t_glass = GpuTimer::new(&dev)?;
    let (mut ms_content, mut ms_glass) = (Vec::new(), Vec::new());
    let mut cpu = Samples::default();
    let start = qpc();
    let mut frame = 0u32;
    let mut shot_done = false;
    let full = RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 };

    loop {
        if !a.free { g.wait_frame(); }
        if !pump() || qpc_to_ms(qpc() - start) / 1000.0 > a.secs {
            break;
        }
        let t0 = qpc();
        unsafe { ctx.OMSetBlendState(None::<&ID3D11BlendState>, None, 0xFFFFFFFF) };

        // 1. content
        t_content.begin(&ctx);
        set_cb(Cb { c0: [w as f32, h as f32, 0.0, 0.0], ..Default::default() });
        draw(&ps_content, &content.rtv, w, h, full, None);
        t_content.end(&ctx);

        // 2. glass: blur chains + composite
        t_glass.begin(&ctx);
        for &(x, y, rw, rh, _) in &regions {
            let pad = 48.0 * s;
            let (x0, y0, x1, y1) = ((x - pad).max(0.0), (y - pad).max(0.0), (x + rw + pad).min(w as f32), (y + rh + pad).min(h as f32));
            // down: content -> L1 -> L2 -> L3
            let mut src: &Target = &content;
            for (k, dst) in levels.iter().enumerate() {
                let f = (1u32 << (k + 1)) as f32;
                let sc = RECT { left: (x0 / f) as i32, top: (y0 / f) as i32, right: (x1 / f).ceil() as i32 + 1, bottom: (y1 / f).ceil() as i32 + 1 };
                set_cb(Cb { c0: [w as f32, h as f32, 1.0 / src.w as f32, 1.0 / src.h as f32], c1: [1.0 / dst.w as f32, 1.0 / dst.h as f32, 0.0, 0.0], ..Default::default() });
                draw(&ps_down, &dst.rtv, dst.w, dst.h, sc, Some(&src.srv));
                src = dst;
            }
            // up: L3 -> L2 -> L1
            for k in (0..2).rev() {
                let dst = &levels[k];
                let f = (1u32 << (k + 1)) as f32;
                let sc = RECT { left: (x0 / f) as i32, top: (y0 / f) as i32, right: (x1 / f).ceil() as i32 + 1, bottom: (y1 / f).ceil() as i32 + 1 };
                set_cb(Cb { c0: [w as f32, h as f32, 1.0 / src.w as f32, 1.0 / src.h as f32], c1: [1.0 / dst.w as f32, 1.0 / dst.h as f32, 0.0, 0.0], ..Default::default() });
                draw(&ps_up, &dst.rtv, dst.w, dst.h, sc, Some(&src.srv));
                src = dst;
            }
        }
        // composite onto the backbuffer: background copy, then lens + tint per region
        unsafe { ctx.CopyResource(g.back_texture(), &content.tex) };
        unsafe { ctx.OMSetBlendState(&blend_alpha, None, 0xFFFFFFFF) };
        for &(x, y, rw, rh, r) in &regions {
            set_cb(Cb {
                c0: [w as f32, h as f32, 0.0, 0.0],
                c2: [x, y, rw, rh],
                c3: [r, 20.0 * s, 16.0 * s, 0.0],
                ..Default::default()
            });
            let sc = RECT { left: x as i32 - 2, top: y as i32 - 2, right: (x + rw) as i32 + 3, bottom: (y + rh) as i32 + 3 };
            // sample the half-resolution blurred copy, but coordinates stay in full-res pixels
            draw(&ps_glass, &g.back_rtv, w, h, sc, Some(&levels[0].srv));
        }
        t_glass.end(&ctx);

        if let Some(path) = &a.shot
            && !shot_done
            && frame == 20
        {
            shot_done = true;
            save_png(&dev, &ctx, g.back_texture(), w, h, path);
        }
        t_content.collect(&ctx, &mut ms_content);
        t_glass.collect(&ctx, &mut ms_glass);
        let _ = g.present(if a.free { 0 } else { 1 });
        frame += 1;
        if frame > 30 {
            cpu.push(qpc_to_ms(qpc() - t0));
        }
    }
    let skip = |v: &Vec<f64>| Samples(v.iter().skip(30).cloned().collect());
    println!("{}", skip(&ms_content).summary("gpu content pass (stand-in page)"));
    println!("{}", skip(&ms_glass).summary(&format!("gpu glass pass ({} regions)", a.regions)));
    println!("{}", cpu.summary("cpu submit"));
    Ok(())
}

fn save_png(dev: &ID3D11Device, ctx: &ID3D11DeviceContext, src: &ID3D11Texture2D, w: u32, h: u32, path: &str) {
    unsafe {
        let td = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..Default::default()
        };
        let mut st = None;
        if dev.CreateTexture2D(&td, None, Some(&mut st)).is_err() {
            return;
        }
        let st = st.unwrap();
        ctx.CopyResource(&st, src);
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        if ctx.Map(&st, 0, D3D11_MAP_READ, 0, Some(&mut m)).is_err() {
            return;
        }
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            let row = std::slice::from_raw_parts((m.pData as *const u8).add((y * m.RowPitch) as usize), (w * 4) as usize);
            for px in row.chunks_exact(4) {
                rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
            }
        }
        ctx.Unmap(&st, 0);
        let _ = image::save_buffer(path, &rgba, w, h, image::ColorType::Rgba8);
        println!("saved {path}");
    }
}
