//! Frame-time breakdown for canvas panning with the Hand tool and mouse wheel.
//!
//! ```sh
//! cargo run --release -p photocraft-ui-egui --example canvas_pan_bench
//! ```
//!
//! Uses a 24 MP document and the real app in an offscreen wgpu harness. Reports frame-step time,
//! synchronous tessellation/paint/readback time, canvas-detail work, and refresh activity
//! separately. The offscreen render time is an upper bound for a windowed frame because it
//! includes readback synchronization.

use std::time::Instant;

use egui::{Event, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, TouchPhase, vec2};
use photocraft_color::{ColorMode, PixelFormat, SampleType};
use photocraft_doc::{Document, Layer};
use photocraft_geom::Size;
use photocraft_ui_egui::state::Tool;
use photocraft_ui_egui::{PhotocraftApp, Services};
use rayon::prelude::*;

type Harness = egui_kittest::Harness<'static, PhotocraftApp>;

const WIDTH: u32 = 6000;
const HEIGHT: u32 = 4000;
const SAMPLES: usize = 90;

#[derive(Clone, Copy)]
struct Frame {
    total_ms: f64,
    step_ms: f64,
    render_ms: f64,
    detail_ms: f64,
    refresh_px: u64,
    refresh_ms: f64,
}

fn document() -> Document {
    let mut doc = Document::new("pan benchmark", Size::new(WIDTH, HEIGHT), ColorMode::Rgb, SampleType::U8);
    let mut layer = Layer::raster("benchmark image", PixelFormat::RGBA8);
    let surface = match layer.surface_mut() {
        Some(surface) => surface,
        None => {
            eprintln!("cannot create benchmark layer surface");
            std::process::exit(1);
        }
    };
    let mut bytes = vec![0_u8; WIDTH as usize * HEIGHT as usize * 4];
    bytes.par_chunks_mut(WIDTH as usize * 4).enumerate().for_each(|(y, row)| {
        for (x, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let shade = ((x / 32 + y / 32) % 2) as u8;
            pixel.copy_from_slice(&[80 + shade * 40, 110 + shade * 30, 150 + shade * 20, 255]);
        }
    });
    surface.write_interleaved(doc.bounds(), &bytes);
    doc.layers.push(layer);
    doc
}

fn frame(h: &mut Harness) -> Frame {
    {
        let perf = &mut h.state_mut().perf;
        perf.spans.clear();
        perf.last_refresh = "none";
        perf.last_refresh_px = 0;
        perf.composite_ms = 0.0;
        perf.upload_ms = 0.0;
    }
    let step_start = Instant::now();
    h.step();
    let step_ms = step_start.elapsed().as_secs_f64() * 1000.0;
    let render_start = Instant::now();
    let (detail_ms, refresh_px, refresh_ms) = {
        let perf = &h.state().perf;
        (perf.spans.get("canvas detail").copied().unwrap_or(0.0), perf.last_refresh_px, perf.composite_ms + perf.upload_ms)
    };
    let _ = h.render();
    let render_ms = render_start.elapsed().as_secs_f64() * 1000.0;
    Frame { total_ms: step_ms + render_ms, step_ms, render_ms, detail_ms, refresh_px, refresh_ms }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    sorted[((sorted.len() - 1) as f64 * p).ceil() as usize]
}

fn report(name: &str, frames: &[Frame]) {
    let mut total: Vec<_> = frames.iter().map(|f| f.total_ms).collect();
    let mut step: Vec<_> = frames.iter().map(|f| f.step_ms).collect();
    let mut render: Vec<_> = frames.iter().map(|f| f.render_ms).collect();
    let mut detail: Vec<_> = frames.iter().map(|f| f.detail_ms).collect();
    total.sort_by(f64::total_cmp);
    step.sort_by(f64::total_cmp);
    render.sort_by(f64::total_cmp);
    detail.sort_by(f64::total_cmp);
    let refresh_frames = frames.iter().filter(|f| f.refresh_px > 0).count();
    let max_refresh_px = frames.iter().map(|f| f.refresh_px).max().unwrap_or(0);
    let max_refresh_ms = frames.iter().map(|f| f.refresh_ms).fold(0.0, f64::max);
    println!(
        "{name:<18} total p50/p95/max {:>6.2}/{:>6.2}/{:>6.2} ms | app step p50/p95 {:>6.2}/{:>6.2} ms | \
         offscreen paint p50/p95 {:>6.2}/{:>6.2} ms | detail p95 {:>6.2} ms | refresh {refresh_frames}/{:>2}, \
         max {max_refresh_px} px / {max_refresh_ms:.2} ms",
        percentile(&total, 0.50),
        percentile(&total, 0.95),
        total[total.len() - 1],
        percentile(&step, 0.50),
        percentile(&step, 0.95),
        percentile(&render, 0.50),
        percentile(&render, 0.95),
        percentile(&detail, 0.95),
        frames.len(),
    );
}

fn main() {
    let builder = egui_kittest::Harness::builder().with_size(vec2(1600.0, 1000.0));
    let mut h: Harness = builder.wgpu_setup(photocraft_ui_egui::gpu_canvas::wgpu_setup()).build_eframe(move |cc| {
        PhotocraftApp::setup_context(&cc.egui_ctx, Default::default());
        let mut app = PhotocraftApp::new(photocraft_engine::Session::new(), Services::default());
        if let Some(render_state) = cc.wgpu_render_state.as_ref() {
            app.set_wgpu(render_state.clone());
        }
        app.session.open_document(document(), Some("pan-benchmark.pcraft".into()));
        app.sync_views();
        app
    });

    for _ in 0..12 {
        frame(&mut h);
    }
    {
        let app = h.state_mut();
        app.ui.extras.rulers = false;
        app.ui.tool = Tool::Hand;
        if let Some(view) = app.ui.views.first_mut() {
            view.zoom = 1.0;
            view.center = [WIDTH as f32 / 2.0, HEIGHT as f32 / 2.0];
            view.fit_pending = false;
        }
    }
    for _ in 0..8 {
        frame(&mut h);
    }
    let (gpu, adapter, backend) = {
        let perf = &h.state().perf;
        (perf.gpu, perf.gpu_info.adapter.clone(), perf.gpu_info.backend.clone())
    };
    println!("document {WIDTH}×{HEIGHT}; harness 1600×1000; samples {SAMPLES}; GPU canvas {gpu}; adapter {adapter} ({backend})");

    let idle: Vec<_> = (0..SAMPLES).map(|_| frame(&mut h)).collect();
    report("idle", &idle);

    let point = h.state().last_canvas_rect.center();
    h.event(Event::PointerMoved(point));
    let _ = frame(&mut h);
    h.event(Event::PointerButton { pos: point, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    let _ = frame(&mut h);
    let mut pan = Vec::with_capacity(SAMPLES);
    for i in 0..SAMPLES {
        let offset = if i % 2 == 0 { 24.0 } else { -24.0 };
        h.event(Event::PointerMoved(point + vec2(offset, offset * 0.6)));
        pan.push(frame(&mut h));
    }
    let drag_delta = {
        let view = h.state().ui.views.first();
        view.map(|v| [v.center[0] - WIDTH as f32 / 2.0, v.center[1] - HEIGHT as f32 / 2.0]).unwrap_or([0.0, 0.0])
    };
    h.event(Event::PointerButton { pos: point, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    let _ = frame(&mut h);
    if drag_delta == [0.0, 0.0] {
        eprintln!("Hand-drag input did not move the camera; benchmark interaction was not exercised");
        std::process::exit(1);
    }
    report("hand-drag pan", &pan);
    println!("  camera delta from drag: [{:.1}, {:.1}] document px", drag_delta[0], drag_delta[1]);

    let wheel_start = h.state().ui.views.first().map(|v| v.center).unwrap_or([0.0, 0.0]);
    let mut wheel = Vec::with_capacity(SAMPLES);
    for _ in 0..SAMPLES {
        h.event(Event::MouseWheel {
            source: MouseWheelSource::Unknown,
            unit: MouseWheelUnit::Point,
            delta: vec2(0.0, -24.0),
            phase: TouchPhase::Move,
            modifiers: Modifiers::NONE,
        });
        wheel.push(frame(&mut h));
    }
    let wheel_delta = h.state().ui.views.first().map(|v| [v.center[0] - wheel_start[0], v.center[1] - wheel_start[1]]).unwrap_or([0.0, 0.0]);
    if wheel_delta == [0.0, 0.0] {
        eprintln!("Mouse-wheel input did not move the camera; check the scroll-zoom preference and benchmark interaction");
        std::process::exit(1);
    }
    report("wheel scroll pan", &wheel);
    println!("  camera delta from wheel: [{:.1}, {:.1}] document px", wheel_delta[0], wheel_delta[1]);
}
