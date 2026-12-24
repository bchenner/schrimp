//! `schrimp-gpu run <jobs>`: runs shaders on data from a text file and prints what they leave in their buffers.
//!
//! ```text
//! shader <path of the .wgsl file>
//! entry <name>
//! groups <x> <y>
//! in <word> ..      a read-only buffer: its 32-bit words in hex
//! mut <word> ..     a buffer that the shader writes
//! uniform <word> ..
//! end
//! ```
//!
//! The buffers have the bindings 0, 1, .. of group 0 in the order of the lines. For each job there is a line
//! `ok <word> .. ; <word> ..` with the `mut` buffers, or `error <what the driver says>`.

use wgpu::util::DeviceExt;

use crate::init_gpu;

#[derive(Default)]
struct Job {
    shader: String,
    entry: String,
    groups: [u32; 2],
    buffers: Vec<(wgpu::BufferBindingType, Vec<u32>)>,
}

pub async fn cmd_run(args: &[String]) {
    let path = args.first().expect("usage: schrimp-gpu run <jobs>");
    let text = std::fs::read_to_string(path).expect("read the jobs");
    let (adapter, device, queue) = init_gpu().await;
    let info = adapter.get_info();
    println!("adapter {} ({:?}, {:?})", info.name, info.backend, info.device_type);
    let mut job = Job::default();
    for line in text.lines() {
        let (what, rest) = line.split_once(' ').unwrap_or((line, ""));
        let words = |radix: u32| -> Vec<u32> {
            rest.split_whitespace().map(|w| u32::from_str_radix(w, radix).expect("a 32-bit word")).collect()
        };
        let storage = |read_only: bool| wgpu::BufferBindingType::Storage { read_only };
        match what {
            "shader" => job.shader = rest.to_string(),
            "entry" => job.entry = rest.to_string(),
            "groups" => job.groups = words(10).try_into().expect("two numbers of workgroups"),
            "in" => job.buffers.push((storage(true), words(16))),
            "mut" => job.buffers.push((storage(false), words(16))),
            "uniform" => job.buffers.push((wgpu::BufferBindingType::Uniform, words(16))),
            "end" => match run(&device, &queue, &std::mem::take(&mut job)).await {
                Ok(bufs) => {
                    let show = |b: &Vec<u32>| b.iter().map(|w| format!("{:x}", w)).collect::<Vec<_>>().join(" ");
                    println!("ok {}", bufs.iter().map(show).collect::<Vec<_>>().join(";"));
                }
                Err(e) => println!("error {}", e.replace('\n', " | ")),
            },
            _ => panic!("no line of a job: {}", line),
        }
    }
}

async fn run(device: &wgpu::Device, queue: &wgpu::Queue, job: &Job) -> Result<Vec<Vec<u32>>, String> {
    let src = std::fs::read_to_string(&job.shader).map_err(|e| e.to_string())?;
    device.push_error_scope(wgpu::ErrorFilter::Validation);
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        // Naga 24 knows the subgroup functions, but not the line that WGSL wants before them.
        source: wgpu::ShaderSource::Wgsl(src.replace("enable subgroups;", "").into()),
    });
    // An automatic layout has no place for a buffer that the shader does not use.
    let entries: Vec<_> = (0..)
        .zip(&job.buffers)
        .map(|(binding, (ty, _))| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer { ty: *ty, has_dynamic_offset: false, min_binding_size: None },
            count: None,
        })
        .collect();
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: None, entries: &entries });
    let all = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: None,
        bind_group_layouts: &[&layout],
        push_constant_ranges: &[],
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: None,
        layout: Some(&all),
        module: &module,
        entry_point: Some(&job.entry),
        compilation_options: Default::default(),
        cache: None,
    });
    let uniform = wgpu::BufferBindingType::Uniform;
    let buffers: Vec<wgpu::Buffer> = job
        .buffers
        .iter()
        .map(|(ty, words)| {
            let to = if *ty == uniform { wgpu::BufferUsages::UNIFORM } else { wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC };
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(words), usage: to })
        })
        .collect();
    let bound: Vec<_> =
        (0..).zip(&buffers).map(|(binding, b)| wgpu::BindGroupEntry { binding, resource: b.as_entire_binding() }).collect();
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &layout, entries: &bound });
    if let Some(e) = device.pop_error_scope().await {
        return Err(e.to_string());
    }

    device.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut enc = device.create_command_encoder(&Default::default());
    {
        let mut pass = enc.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(job.groups[0], job.groups[1], 1);
    }
    let written = job.buffers.iter().zip(&buffers).filter(|((ty, _), _)| matches!(ty, wgpu::BufferBindingType::Storage { read_only: false }));
    let copies: Vec<wgpu::Buffer> = written
        .map(|(_, b)| {
            let usage = wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST;
            let copy = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: b.size(), usage, mapped_at_creation: false });
            enc.copy_buffer_to_buffer(b, 0, &copy, 0, b.size());
            copy
        })
        .collect();
    queue.submit(Some(enc.finish()));
    if let Some(e) = device.pop_error_scope().await {
        return Err(e.to_string());
    }
    for c in &copies {
        c.slice(..).map_async(wgpu::MapMode::Read, |r| r.expect("map the copy of a buffer"));
    }
    device.poll(wgpu::Maintain::Wait);
    Ok(copies.iter().map(|c| bytemuck::cast_slice(&c.slice(..).get_mapped_range()).to_vec()).collect())
}
