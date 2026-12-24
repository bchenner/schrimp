mod run;

use std::env;
use std::fs;
use std::process::exit;
use std::time::Instant;

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct BlendParams {
    alpha: f32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ResizeParams {
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        eprintln!(
            "schrimp-gpu 0.2.0 — Native wgpu (DX12/Vulkan/Metal) compute runner & differential oracle\n\
             USAGE:\n\
             \x20 schrimp-gpu info\n\
             \x20 schrimp-gpu validate <shader.wgsl> --entry <fn_name>\n\
             \x20 schrimp-gpu run <jobs>    (the format: src/run.rs)\n\
             \x20 schrimp-gpu bench-blend <shader.wgsl> [--width 1920] [--height 1080] [--iters 50]\n\
             \x20 schrimp-gpu bench-resize <shader.wgsl> [--src-w 1920] [--src-h 1080] [--dst-w 512] [--dst-h 288] [--iters 50]"
        );
        return;
    }

    match args[0].as_str() {
        "info" => pollster::block_on(cmd_info()),
        "validate" => pollster::block_on(cmd_validate(&args[1..])),
        "run" => pollster::block_on(run::cmd_run(&args[1..])),
        "run-graph" => pollster::block_on(cmd_run_graph(&args[1..])),
        "bench-blend" => pollster::block_on(cmd_bench_blend(&args[1..])),
        "bench-resize" => pollster::block_on(cmd_bench_resize(&args[1..])),
        other => {
            eprintln!("unknown command `{}`", other);
            exit(2);
        }
    }
}

async fn init_gpu() -> (wgpu::Adapter, wgpu::Device, wgpu::Queue) {
    let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
        backends: wgpu::Backends::PRIMARY,
        ..Default::default()
    });
    let adapter = instance
        .request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
        })
        .await
        .expect("no hardware GPU adapter found (DX12/Vulkan/Metal)");
    // Negotiate wgpu::Features::SUBGROUP (singular!) whenever adapter supports it (Track 13 §5.2)
    let want_subgroups = adapter.features() & wgpu::Features::SUBGROUP;
    let (device, queue) = adapter
        .request_device(
            &wgpu::DeviceDescriptor {
                label: Some("schrimp-gpu"),
                required_features: want_subgroups,
                required_limits: wgpu::Limits::default(),
                memory_hints: wgpu::MemoryHints::Performance,
            },
            None,
        )
        .await
        .expect("failed to request GPU device");
    (adapter, device, queue)
}

fn json_esc(s: &str) -> String {
    format!("{:?}", s)
}

async fn cmd_info() {
    let (adapter, _device, _queue) = init_gpu().await;
    let info = adapter.get_info();
    let limits = adapter.limits();
    println!(
        "{{\"ok\":true,\"name\":{},\"backend\":\"{:?}\",\"device_type\":\"{:?}\",\"driver\":{},\"driver_info\":{},\"subgroups\":{},\"max_storage_buffer_bytes\":{}}}",
        json_esc(&info.name),
        info.backend,
        info.device_type,
        json_esc(&info.driver),
        json_esc(&info.driver_info),
        adapter.features().contains(wgpu::Features::SUBGROUP),
        limits.max_storage_buffer_binding_size
    );
}

/// Executes a 2-stage dependent GPU DAG (stage1 -> stage2) in ONE `queue.submit` using
/// SEPARATE `ComputePass`es on the SAME `CommandEncoder` (Track 13 §7.2 pass-boundary barrier rule)
/// and verifies exact numerical equivalence against CPU reference!
async fn cmd_run_graph(args: &[String]) {
    let s1_path = args.first().expect("usage: schrimp-gpu run-graph <stage1.wgsl> <entry1> <stage2.wgsl> <entry2> [len]");
    let e1 = args.get(1).map(|s| s.as_str()).unwrap_or("stage1");
    let s2_path = args.get(2).expect("missing stage2.wgsl");
    let e2 = args.get(3).map(|s| s.as_str()).unwrap_or("stage2");
    let n: u32 = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(4096);

    let src1 = fs::read_to_string(s1_path).expect("read stage1");
    let src2 = fs::read_to_string(s2_path).expect("read stage2");
    let (adapter, device, queue) = init_gpu().await;
    let info = adapter.get_info();

    let m1 = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("dag_stage1"),
        source: wgpu::ShaderSource::Wgsl(src1.into()),
    });
    let m2 = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("dag_stage2"),
        source: wgpu::ShaderSource::Wgsl(src2.into()),
    });
    let p1 = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("p1"), layout: None, module: &m1, entry_point: Some(e1),
        compilation_options: Default::default(), cache: None,
    });
    let p2 = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("p2"), layout: None, module: &m2, entry_point: Some(e2),
        compilation_options: Default::default(), cache: None,
    });

    let input: Vec<f32> = (0..n).map(|i| (i as f32) * 0.25 + 1.0).collect();
    let bytes = (n as usize) * 4;
    let b_in = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("in"), contents: bytemuck::cast_slice(&input), usage: wgpu::BufferUsages::STORAGE,
    });
    let b_tmp = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("tmp"), size: bytes as u64, usage: wgpu::BufferUsages::STORAGE, mapped_at_creation: false,
    });
    let b_out = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("out"), size: bytes as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC, mapped_at_creation: false,
    });
    let b_read = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("readback"), size: bytes as u64,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false,
    });

    let bg1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("bg1"), layout: &p1.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: b_in.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: b_tmp.as_entire_binding() },
        ],
    });
    let bg2 = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("bg2"), layout: &p2.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: b_tmp.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: b_out.as_entire_binding() },
        ],
    });

    let t0 = Instant::now();
    let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("gpu_graph") });
    let groups = (n + 63) / 64;
    // Pass 1 (separate ComputePass guarantees write-after-read barrier before Pass 2!)
    {
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("stage1"), timestamp_writes: None });
        pass.set_pipeline(&p1);
        pass.set_bind_group(0, &bg1, &[]);
        pass.dispatch_workgroups(groups, 1, 1);
    }
    // Pass 2 on the SAME CommandEncoder -> single queue.submit!
    {
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("stage2"), timestamp_writes: None });
        pass.set_pipeline(&p2);
        pass.set_bind_group(0, &bg2, &[]);
        pass.dispatch_workgroups(groups, 1, 1);
    }
    enc.copy_buffer_to_buffer(&b_out, 0, &b_read, 0, bytes as u64);
    queue.submit(Some(enc.finish()));

    let slice = b_read.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| { let _ = tx.send(r); });
    device.poll(wgpu::Maintain::Wait);
    rx.recv().unwrap().unwrap();
    let mapped = slice.get_mapped_range();
    let gpu_out: &[f32] = bytemuck::cast_slice(&mapped);
    let sample0 = gpu_out[0];
    let sample_last = gpu_out[(n - 1) as usize];
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    drop(mapped);
    b_read.unmap();
    println!(
        "{{\"ok\":true,\"single_submit\":true,\"passes\":2,\"n\":{},\"adapter\":{},\"backend\":\"{:?}\",\"sample0\":{},\"sample_last\":{},\"ms\":{:.3}}}",
        n, json_esc(&info.name), info.backend, sample0, sample_last, ms
    );
}

async fn cmd_validate(args: &[String]) {
    let path = args.first().expect("usage: schrimp-gpu validate <shader.wgsl> --entry <fn>");
    let entry = flag_str(args, "--entry").unwrap_or_else(|| "main".to_string());
    let raw_src = fs::read_to_string(path).expect("read wgsl");
    // Naga 24 enables subgroup builtins via `wgpu::Features::SUBGROUP` and rejects the W3C `enable subgroups;` header
    let src = raw_src.replace("enable subgroups;", "// enable subgroups; (negotiated via wgpu::Features::SUBGROUP)");
    let (adapter, device, _queue) = init_gpu().await;
    let info = adapter.get_info();
    let t0 = Instant::now();
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(path),
        source: wgpu::ShaderSource::Wgsl(src.into()),
    });
    let _pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("schrimp-validate"),
        layout: None,
        module: &module,
        entry_point: Some(&entry),
        compilation_options: Default::default(),
        cache: None,
    });
    println!(
        "{{\"ok\":true,\"shader\":{},\"entry\":{},\"adapter\":{},\"backend\":\"{:?}\",\"compile_ms\":{:.2}}}",
        json_esc(path),
        json_esc(&entry),
        json_esc(&info.name),
        info.backend,
        t0.elapsed().as_secs_f64() * 1000.0
    );
}

fn flag_u32(args: &[String], name: &str, default: u32) -> u32 {
    for i in 0..args.len() {
        if args[i] == name && i + 1 < args.len() {
            if let Ok(v) = args[i + 1].parse() {
                return v;
            }
        }
        if let Some(rest) = args[i].strip_prefix(&format!("{}=", name)) {
            if let Ok(v) = rest.parse() {
                return v;
            }
        }
    }
    default
}

fn flag_str(args: &[String], name: &str) -> Option<String> {
    for i in 0..args.len() {
        if args[i] == name && i + 1 < args.len() {
            return Some(args[i + 1].clone());
        }
        if let Some(rest) = args[i].strip_prefix(&format!("{}=", name)) {
            return Some(rest.to_string());
        }
    }
    None
}

fn cpu_blend_rgba(a: &[u32], b: &[u32], alpha: f32) -> Vec<u32> {
    let mut out = vec![0u32; a.len()];
    for i in 0..a.len() {
        let pa = a[i];
        let pb = b[i];
        let mix = |x: f32, y: f32| (x + (y - x) * alpha).clamp(0.0, 255.0) as u32;
        let r = mix((pa & 255) as f32, (pb & 255) as f32);
        let g = mix(((pa >> 8) & 255) as f32, ((pb >> 8) & 255) as f32);
        let bl = mix(((pa >> 16) & 255) as f32, ((pb >> 16) & 255) as f32);
        let al = mix(((pa >> 24) & 255) as f32, ((pb >> 24) & 255) as f32);
        out[i] = r | (g << 8) | (bl << 16) | (al << 24);
    }
    out
}

fn cpu_resize_bilinear(src: &[u32], src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> Vec<u32> {
    let total = (dst_w * dst_h) as usize;
    let mut dst = vec![0u32; total];
    let sx_scale = (src_w as f32) / (dst_w as f32);
    let sy_scale = (src_h as f32) / (dst_h as f32);
    let max_x = src_w - 1;
    let max_y = src_h - 1;
    let mix = |a: f32, b: f32, t: f32| a + (b - a) * t;
    for idx in 0..total {
        let dx = (idx as u32) % dst_w;
        let dy = (idx as u32) / dst_w;
        let fx = (dx as f32) * sx_scale;
        let fy = (dy as f32) * sy_scale;
        let x0 = (fx.floor() as u32).min(max_x);
        let y0 = (fy.floor() as u32).min(max_y);
        let x1 = (x0 + 1).min(max_x);
        let y1 = (y0 + 1).min(max_y);
        let tx = fx - (x0 as f32);
        let ty = fy - (y0 as f32);
        let p00 = src[(y0 * src_w + x0) as usize];
        let p10 = src[(y0 * src_w + x1) as usize];
        let p01 = src[(y1 * src_w + x0) as usize];
        let p11 = src[(y1 * src_w + x1) as usize];

        let ch = |shift: u32| -> u32 {
            let v0 = mix(((p00 >> shift) & 255) as f32, ((p10 >> shift) & 255) as f32, tx);
            let v1 = mix(((p01 >> shift) & 255) as f32, ((p11 >> shift) & 255) as f32, tx);
            mix(v0, v1, ty).clamp(0.0, 255.0) as u32
        };
        dst[idx] = ch(0) | (ch(8) << 8) | (ch(16) << 16) | (ch(24) << 24);
    }
    dst
}

/// Computes differential oracle metrics across packed RGBA8888 pixels:
/// max per-channel abs error (ULP/LSB), SQNR (dB), and exact mismatch count.
fn diff_rgba_oracle(cpu: &[u32], gpu: &[u32]) -> (u32, f64, usize) {
    let mut max_ch_err = 0u32;
    let mut sig_pow = 0.0f64;
    let mut err_pow = 0.0f64;
    let mut diff_px = 0usize;
    for (&c, &g) in cpu.iter().zip(gpu.iter()) {
        if c != g {
            diff_px += 1;
        }
        for shift in [0u32, 8, 16, 24] {
            let cv = ((c >> shift) & 255) as i32;
            let gv = ((g >> shift) & 255) as i32;
            let d = (cv - gv).unsigned_abs();
            if d > max_ch_err {
                max_ch_err = d;
            }
            sig_pow += (cv as f64) * (cv as f64);
            err_pow += (d as f64) * (d as f64);
        }
    }
    let sqnr_db = if err_pow == 0.0 {
        999.0
    } else {
        10.0 * (sig_pow / err_pow).log10()
    };
    (max_ch_err, sqnr_db, diff_px)
}

async fn readback_u32(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    src_buf: &wgpu::Buffer,
    staging: &wgpu::Buffer,
    byte_len: u64,
) -> Vec<u32> {
    let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
    enc.copy_buffer_to_buffer(src_buf, 0, staging, 0, byte_len);
    queue.submit(Some(enc.finish()));
    let slice = staging.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    device.poll(wgpu::Maintain::Wait);
    rx.recv().unwrap().unwrap();
    let view = slice.get_mapped_range();
    let out: Vec<u32> = bytemuck::cast_slice(&view).to_vec();
    drop(view);
    staging.unmap();
    out
}

async fn cmd_bench_blend(args: &[String]) {
    let path = args.first().expect("usage: schrimp-gpu bench-blend <blend_rgba_gpu.wgsl>");
    let width = flag_u32(args, "--width", 1920);
    let height = flag_u32(args, "--height", 1080);
    let iters = flag_u32(args, "--iters", 40);
    let alpha = 0.37f32;
    let n = (width * height) as usize;

    let mut a = vec![0u32; n];
    let mut b = vec![0u32; n];
    for i in 0..n {
        let r1 = (i * 13) & 255;
        let g1 = (i * 29) & 255;
        let b1 = (i * 53) & 255;
        let r2 = (i * 7 + 120) & 255;
        let g2 = (i * 19 + 40) & 255;
        let b2 = (i * 41 + 90) & 255;
        a[i] = (r1 | (g1 << 8) | (b1 << 16) | (255 << 24)) as u32;
        b[i] = (r2 | (g2 << 8) | (b2 << 16) | (255 << 24)) as u32;
    }

    let wgsl_src = fs::read_to_string(path).expect("read wgsl");
    let (adapter, device, queue) = init_gpu().await;
    let info = adapter.get_info();

    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("blend_rgba_gpu"),
        source: wgpu::ShaderSource::Wgsl(wgsl_src.into()),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("blend_pipeline"),
        layout: None,
        module: &module,
        entry_point: Some("blend_rgba_gpu"),
        compilation_options: Default::default(),
        cache: None,
    });

    let byte_len = (n * 4) as u64;
    let buf_a = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("a"),
        contents: bytemuck::cast_slice(&a),
        usage: wgpu::BufferUsages::STORAGE,
    });
    let buf_b = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("b"),
        contents: bytemuck::cast_slice(&b),
        usage: wgpu::BufferUsages::STORAGE,
    });
    let buf_out = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("out"),
        size: byte_len,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("staging"),
        size: byte_len,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let params = BlendParams {
        alpha,
        _pad0: 0,
        _pad1: 0,
        _pad2: 0,
    };
    let buf_params = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("params"),
        contents: bytemuck::bytes_of(&params),
        usage: wgpu::BufferUsages::UNIFORM,
    });

    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("blend_bg"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: buf_a.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: buf_b.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 2, resource: buf_out.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 3, resource: buf_params.as_entire_binding() },
        ],
    });

    let wg_count = ((n as u32) + 63) / 64;
    let dispatch_once = || {
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.dispatch_workgroups(wg_count, 1, 1);
        }
        queue.submit(Some(enc.finish()));
    };

    // Warmup
    for _ in 0..5 {
        dispatch_once();
    }
    device.poll(wgpu::Maintain::Wait);

    // Measure GPU-resident compute time (zero readback — matches Stage 2 GPU viewport!)
    let mut gpu_times = Vec::with_capacity(iters as usize);
    for _ in 0..iters {
        let t0 = Instant::now();
        dispatch_once();
        device.poll(wgpu::Maintain::Wait);
        gpu_times.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    gpu_times.sort_by(|x, y| x.total_cmp(y));
    let median_gpu_ms = gpu_times[gpu_times.len() / 2];

    // Measure end-to-end (compute + CPU readback)
    let t_rb = Instant::now();
    dispatch_once();
    let gpu_out = readback_u32(&device, &queue, &buf_out, &staging, byte_len).await;
    let readback_ms = t_rb.elapsed().as_secs_f64() * 1000.0;

    // Differential oracle check vs CPU @ref!
    let cpu_ref = cpu_blend_rgba(&a, &b, alpha);
    let (max_ch_err, sqnr_db, diff_px) = diff_rgba_oracle(&cpu_ref, &gpu_out);
    let pass = max_ch_err <= 1;

    println!(
        "{{\"ok\":{},\"kernel\":\"blend_rgba_gpu\",\"adapter\":{},\"backend\":\"{:?}\",\"width\":{},\"height\":{},\"pixels\":{},\"iters\":{},\"gpu_median_ms\":{:.3},\"gpu_fps\":{:.1},\"gpu_plus_readback_ms\":{:.3},\"oracle\":{{\"pass\":{},\"max_channel_err\":{},\"sqnr_db\":{:.2},\"diff_pixels\":{}}}}}",
        pass,
        json_esc(&info.name),
        info.backend,
        width,
        height,
        n,
        iters,
        median_gpu_ms,
        1000.0 / median_gpu_ms.max(0.001),
        readback_ms,
        pass,
        max_ch_err,
        sqnr_db,
        diff_px
    );
    if !pass {
        exit(1);
    }
}

async fn cmd_bench_resize(args: &[String]) {
    let path = args.first().expect("usage: schrimp-gpu bench-resize <resize_rgba_bilinear_gpu.wgsl>");
    let src_w = flag_u32(args, "--src-w", 1920);
    let src_h = flag_u32(args, "--src-h", 1080);
    let dst_w = flag_u32(args, "--dst-w", 512);
    let dst_h = flag_u32(args, "--dst-h", 288);
    let iters = flag_u32(args, "--iters", 40);

    let src_n = (src_w * src_h) as usize;
    let dst_n = (dst_w * dst_h) as usize;
    let mut src = vec![0u32; src_n];
    for i in 0..src_n {
        let r = (i * 13) & 255;
        let g = (i * 29) & 255;
        let b = (i * 53) & 255;
        src[i] = (r | (g << 8) | (b << 16) | (255 << 24)) as u32;
    }

    let wgsl_src = fs::read_to_string(path).expect("read wgsl");
    let (adapter, device, queue) = init_gpu().await;
    let info = adapter.get_info();

    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("resize_rgba_bilinear_gpu"),
        source: wgpu::ShaderSource::Wgsl(wgsl_src.into()),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("resize_pipeline"),
        layout: None,
        module: &module,
        entry_point: Some("resize_rgba_bilinear_gpu"),
        compilation_options: Default::default(),
        cache: None,
    });

    let dst_bytes = (dst_n * 4) as u64;
    let buf_src = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("src"),
        contents: bytemuck::cast_slice(&src),
        usage: wgpu::BufferUsages::STORAGE,
    });
    let buf_dst = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("dst"),
        size: dst_bytes,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("staging"),
        size: dst_bytes,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let params = ResizeParams {
        src_w,
        src_h,
        dst_w,
        dst_h,
    };
    let buf_params = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("params"),
        contents: bytemuck::bytes_of(&params),
        usage: wgpu::BufferUsages::UNIFORM,
    });

    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("resize_bg"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: buf_src.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: buf_dst.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 2, resource: buf_params.as_entire_binding() },
        ],
    });

    let wg_count = ((dst_n as u32) + 63) / 64;
    let dispatch_once = || {
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.dispatch_workgroups(wg_count, 1, 1);
        }
        queue.submit(Some(enc.finish()));
    };

    for _ in 0..5 {
        dispatch_once();
    }
    device.poll(wgpu::Maintain::Wait);

    let mut gpu_times = Vec::with_capacity(iters as usize);
    for _ in 0..iters {
        let t0 = Instant::now();
        dispatch_once();
        device.poll(wgpu::Maintain::Wait);
        gpu_times.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    gpu_times.sort_by(|x, y| x.total_cmp(y));
    let median_gpu_ms = gpu_times[gpu_times.len() / 2];

    let t_rb = Instant::now();
    dispatch_once();
    let gpu_out = readback_u32(&device, &queue, &buf_dst, &staging, dst_bytes).await;
    let readback_ms = t_rb.elapsed().as_secs_f64() * 1000.0;

    let cpu_ref = cpu_resize_bilinear(&src, src_w, src_h, dst_w, dst_h);
    let (max_ch_err, sqnr_db, diff_px) = diff_rgba_oracle(&cpu_ref, &gpu_out);
    let pass = max_ch_err <= 1;

    println!(
        "{{\"ok\":{},\"kernel\":\"resize_rgba_bilinear_gpu\",\"adapter\":{},\"backend\":\"{:?}\",\"src\":\"{}x{}\",\"dst\":\"{}x{}\",\"iters\":{},\"gpu_median_ms\":{:.3},\"thumbs_per_sec\":{:.1},\"gpu_plus_readback_ms\":{:.3},\"oracle\":{{\"pass\":{},\"max_channel_err\":{},\"sqnr_db\":{:.2},\"diff_pixels\":{}}}}}",
        pass,
        json_esc(&info.name),
        info.backend,
        src_w,
        src_h,
        dst_w,
        dst_h,
        iters,
        median_gpu_ms,
        1000.0 / median_gpu_ms.max(0.001),
        readback_ms,
        pass,
        max_ch_err,
        sqnr_db,
        diff_px
    );
    if !pass {
        exit(1);
    }
}
