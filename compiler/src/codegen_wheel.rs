//! Zero-Copy PyTorch / NumPy DLPack (`DLManagedTensor` v0.8 & `DLManagedTensorVersioned` v1.0)
//! + Python `abi3` Wheel Export (`--target=wheel`, `@py_export`, `@torch_op`) — Track 14 §6.

use std::fs;
use std::path::Path;

use crate::ast::*;
use crate::codegen_rust::{is_ffi_exportable, python_bindings};
use crate::sha256::sha256_b64url_nopad;

/// Pure-Rust zero-dependency DLPack C ABI + zero-copy export/consume shims appended to
/// generated `cdylib` when compiling `--target=wheel` or `@py_export`/`@torch_op` modules.
pub const DLPACK_RUST_FFI_SHIM: &str = r#"
// --- Schrimp Zero-Copy DLPack v0.8 / v1.0 C ABI (zero external crates) ---
pub const K_DL_CPU: i32 = 1;
pub const K_DL_FLOAT: u8 = 2;
pub const DLPACK_FLAG_READ_ONLY: u64 = 1 << 0;

#[repr(C)] #[derive(Clone, Copy)] pub struct DLPackVersion { pub major: u32, pub minor: u32 }
#[repr(C)] #[derive(Clone, Copy)] pub struct DLDevice { pub device_type: i32, pub device_id: i32 }
#[repr(C)] #[derive(Clone, Copy)] pub struct DLDataType { pub code: u8, pub bits: u8, pub lanes: u16 }

#[repr(C)]
pub struct DLTensor {
    pub data: *mut std::ffi::c_void,
    pub device: DLDevice,
    pub ndim: i32,
    pub dtype: DLDataType,
    pub shape: *mut i64,
    pub strides: *mut i64,
    pub byte_offset: u64,
}

#[repr(C)]
pub struct DLManagedTensor {
    pub dl_tensor: DLTensor,
    pub manager_ctx: *mut std::ffi::c_void,
    pub deleter: Option<unsafe extern "C" fn(*mut DLManagedTensor)>,
}

#[repr(C)]
pub struct DLManagedTensorVersioned {
    pub version: DLPackVersion,
    pub manager_ctx: *mut std::ffi::c_void,
    pub deleter: Option<unsafe extern "C" fn(*mut DLManagedTensorVersioned)>,
    pub flags: u64,
    pub dl_tensor: DLTensor,
}

struct OwnedF32Ctx {
    _data: Vec<f32>,
    _shape: Box<[i64; 1]>,
    _strides: Box<[i64; 1]>,
}

unsafe extern "C" fn __smp_dl_deleter_v08(managed: *mut DLManagedTensor) {
    if managed.is_null() { return; }
    unsafe {
        let m = Box::from_raw(managed);
        if !m.manager_ctx.is_null() {
            let _ = Box::from_raw(m.manager_ctx as *mut OwnedF32Ctx);
        }
    }
}

unsafe extern "C" fn __smp_dl_deleter_v10(managed: *mut DLManagedTensorVersioned) {
    if managed.is_null() { return; }
    unsafe {
        let m = Box::from_raw(managed);
        if !m.manager_ctx.is_null() {
            let _ = Box::from_raw(m.manager_ctx as *mut OwnedF32Ctx);
        }
    }
}

/// Allocates a Schrimp-owned f32 buffer and exports it as a zero-copy DLPack 0.8 `DLManagedTensor`.
#[unsafe(no_mangle)]
pub extern "C" fn schrimp_dlpack_new_f32(len: usize, fill: f32) -> *mut DLManagedTensor {
    let mut data = vec![fill; len];
    let data_ptr = data.as_mut_ptr() as *mut std::ffi::c_void;
    let mut shape = Box::new([len as i64]);
    let shape_ptr = shape.as_mut_ptr();
    let mut strides = Box::new([1i64]);
    let strides_ptr = strides.as_mut_ptr();
    let ctx = Box::new(OwnedF32Ctx { _data: data, _shape: shape, _strides: strides });
    let ctx_ptr = Box::into_raw(ctx) as *mut std::ffi::c_void;
    let managed = Box::new(DLManagedTensor {
        dl_tensor: DLTensor {
            data: data_ptr,
            device: DLDevice { device_type: K_DL_CPU, device_id: 0 },
            ndim: 1,
            dtype: DLDataType { code: K_DL_FLOAT, bits: 32, lanes: 1 },
            shape: shape_ptr,
            strides: strides_ptr,
            byte_offset: 0,
        },
        manager_ctx: ctx_ptr,
        deleter: Some(__smp_dl_deleter_v08),
    });
    Box::into_raw(managed)
}

/// Allocates a Schrimp-owned f32 buffer and exports it as a zero-copy DLPack 1.0 `DLManagedTensorVersioned`.
#[unsafe(no_mangle)]
pub extern "C" fn schrimp_dlpack_new_f32_v10(len: usize, fill: f32) -> *mut DLManagedTensorVersioned {
    let mut data = vec![fill; len];
    let data_ptr = data.as_mut_ptr() as *mut std::ffi::c_void;
    let mut shape = Box::new([len as i64]);
    let shape_ptr = shape.as_mut_ptr();
    let mut strides = Box::new([1i64]);
    let strides_ptr = strides.as_mut_ptr();
    let ctx = Box::new(OwnedF32Ctx { _data: data, _shape: shape, _strides: strides });
    let ctx_ptr = Box::into_raw(ctx) as *mut std::ffi::c_void;
    let managed = Box::new(DLManagedTensorVersioned {
        version: DLPackVersion { major: 1, minor: 0 },
        manager_ctx: ctx_ptr,
        deleter: Some(__smp_dl_deleter_v10),
        flags: 0,
        dl_tensor: DLTensor {
            data: data_ptr,
            device: DLDevice { device_type: K_DL_CPU, device_id: 0 },
            ndim: 1,
            dtype: DLDataType { code: K_DL_FLOAT, bits: 32, lanes: 1 },
            shape: shape_ptr,
            strides: strides_ptr,
            byte_offset: 0,
        },
    });
    Box::into_raw(managed)
}

/// Returns the raw data pointer inside a `DLManagedTensor` (for verifying zero-copy pointer identity!).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn schrimp_dlpack_data_ptr(managed: *const DLManagedTensor) -> usize {
    if managed.is_null() { return 0; }
    unsafe { ((*managed).dl_tensor.data as usize) + ((*managed).dl_tensor.byte_offset as usize) }
}

/// Consumes a borrowed `DLTensor` in-place (honoring `byte_offset`) and multiplies every f32 element by `scale`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn schrimp_dlpack_scale_inplace_f32(managed: *mut DLManagedTensor, scale: f32) -> i32 {
    if managed.is_null() { return -1; }
    unsafe {
        let t = &(*managed).dl_tensor;
        if t.device.device_type != K_DL_CPU || t.dtype.code != K_DL_FLOAT || t.dtype.bits != 32 { return -2; }
        let mut total: usize = 1;
        for d in 0..(t.ndim as usize) {
            total = total.saturating_mul((*t.shape.add(d)) as usize);
        }
        let base = (t.data as *mut u8).add(t.byte_offset as usize) as *mut f32;
        let sl = std::slice::from_raw_parts_mut(base, total);
        for x in sl.iter_mut() {
            *x *= scale;
        }
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn schrimp_dlpack_free_v08(managed: *mut DLManagedTensor) {
    if !managed.is_null() {
        unsafe {
            if let Some(del) = (*managed).deleter {
                del(managed);
            }
        }
    }
}
"#;

/// Generates a complete PEP 427 `abi3` wheel staging package (`pyproject.toml`, `<pkg>/__init__.py`
/// with zero-copy NumPy & PyTorch DLPack + `@torch_op` `torch.library.custom_op`, and `.dist-info/`
/// `METADATA`, `WHEEL`, `RECORD` with exact SHA-256 checksums!).
pub fn emit_python_wheel_package(
    prog: &Program,
    pkg_name: &str,
    lib_filename: &str,
    lib_path: &Path,
    out_dir: &Path,
) -> Result<(String, String), String> {
    let pkg_dir = out_dir.join(pkg_name);
    let dist_info = out_dir.join(format!("{}-0.5.0.dist-info", pkg_name));
    fs::create_dir_all(&pkg_dir).map_err(|e| e.to_string())?;
    fs::create_dir_all(&dist_info).map_err(|e| e.to_string())?;

    // Copy compiled lib*.{dll,so,dylib} into package dir
    let dest_lib = pkg_dir.join(lib_filename);
    fs::copy(lib_path, &dest_lib).map_err(|e| format!("copy cdylib into wheel pkg: {}", e))?;

    // What the library exports: `lib.<name>` of anything else would fail when the package is imported.
    let mut exported_fns = Vec::new();
    let mut torch_ops = Vec::new();
    for item in &prog.items {
        if let Item::Fn(f) = item {
            let has_torch = f.sig.attrs.iter().any(|a| a.name == "torch_op");
            if f.sig.is_pub && !f.sig.is_gpu && is_ffi_exportable(&f.sig) {
                exported_fns.push(f.sig.name.clone());
                if has_torch {
                    torch_ops.push(f.sig.name.clone());
                }
            }
        }
    }

    let init_py = build_wheel_init_py(pkg_name, lib_filename, &python_bindings(prog), &exported_fns, &torch_ops);
    let init_path = pkg_dir.join("__init__.py");
    fs::write(&init_path, &init_py).map_err(|e| e.to_string())?;

    let pyproject = format!(
        "[build-system]\nrequires = [\"setuptools>=68\"]\nbuild-backend = \"setuptools.build_meta\"\n\n\
         [project]\nname = {:?}\nversion = \"0.5.0\"\nrequires-python = \">=3.9\"\n\
         description = \"Zero-copy Schrimp (.smp) abi3 + DLPack extension\"\n",
        pkg_name
    );
    fs::write(out_dir.join("pyproject.toml"), &pyproject).map_err(|e| e.to_string())?;

    let plat_tag = if cfg!(windows) {
        "win_amd64"
    } else if cfg!(target_os = "macos") {
        "macosx_11_0_arm64"
    } else {
        "manylinux_2_17_x86_64"
    };

    let metadata = format!(
        "Metadata-Version: 2.1\nName: {}\nVersion: 0.5.0\nRequires-Python: >=3.9\nSummary: Zero-copy Schrimp (.smp) abi3 + DLPack extension\n",
        pkg_name
    );
    let wheel_meta = format!(
        "Wheel-Version: 1.0\nGenerator: schrimp 0.5.0\nRoot-Is-Purelib: false\nTag: cp39-abi3-{}\n",
        plat_tag
    );
    fs::write(dist_info.join("METADATA"), &metadata).map_err(|e| e.to_string())?;
    fs::write(dist_info.join("WHEEL"), &wheel_meta).map_err(|e| e.to_string())?;

    // Compute exact PEP 427 RECORD sha256 entries
    let mut record = String::new();
    let files_to_hash = [
        (format!("{}/__init__.py", pkg_name), init_path.clone()),
        (format!("{}/{}", pkg_name, lib_filename), dest_lib.clone()),
        (format!("{}-0.5.0.dist-info/METADATA", pkg_name), dist_info.join("METADATA")),
        (format!("{}-0.5.0.dist-info/WHEEL", pkg_name), dist_info.join("WHEEL")),
    ];
    for (rel, full) in &files_to_hash {
        let bytes = fs::read(full).map_err(|e| e.to_string())?;
        record.push_str(&format!("{},sha256={},{}\n", rel, sha256_b64url_nopad(&bytes), bytes.len()));
    }
    record.push_str(&format!("{}-0.5.0.dist-info/RECORD,,\n", pkg_name));
    fs::write(dist_info.join("RECORD"), &record).map_err(|e| e.to_string())?;

    Ok((pkg_dir.display().to_string(), format!("{}-0.5.0-cp39-abi3-{}", pkg_name, plat_tag)))
}

fn build_wheel_init_py(pkg_name: &str, lib_filename: &str, bindings: &str, exported: &[String], torch_ops: &[String]) -> String {
    let mut s = String::new();
    s.push_str("# Auto-generated by Schrimp v0.5 (--target=wheel, cp39-abi3 + Zero-Copy DLPack)\n");
    s.push_str("import ctypes\nimport os\n\n");
    s.push_str(&format!(
        "_LIB_PATH = os.path.join(os.path.dirname(os.path.abspath(__file__)), {:?})\n",
        lib_filename
    ));
    s.push_str("_lib = ctypes.CDLL(_LIB_PATH)\n");
    s.push_str("_lib.schrimp_dlpack_new_f32.argtypes = [ctypes.c_size_t, ctypes.c_float]\n");
    s.push_str("_lib.schrimp_dlpack_new_f32.restype = ctypes.c_void_p\n");
    s.push_str("_lib.schrimp_dlpack_data_ptr.argtypes = [ctypes.c_void_p]\n");
    s.push_str("_lib.schrimp_dlpack_data_ptr.restype = ctypes.c_size_t\n");
    s.push_str("_lib.schrimp_dlpack_scale_inplace_f32.argtypes = [ctypes.c_void_p, ctypes.c_float]\n");
    s.push_str("_lib.schrimp_dlpack_scale_inplace_f32.restype = ctypes.c_int32\n");
    s.push_str("_lib.schrimp_dlpack_free_v08.argtypes = [ctypes.c_void_p]\n");
    s.push_str("_lib.schrimp_dlpack_free_v08.restype = None\n\n");

    s.push_str("# Pin static C string names (CPython PyCapsule_New does NOT strdup `name`!)\n");
    s.push_str("# Use NULL PyCapsule destructor to avoid ctypes CFUNCTYPE GC re-entrancy; NumPy/PyTorch invoke Rust `managed.deleter` directly on free.\n");
    s.push_str("_DLTENSOR_NAME = ctypes.c_char_p(b'dltensor')\n");
    s.push_str("_DLTENSOR_V10_NAME = ctypes.c_char_p(b'dltensor_versioned')\n");
    s.push_str("_pyapi = ctypes.pythonapi\n");
    s.push_str("_pyapi.PyCapsule_New.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_void_p]\n");
    s.push_str("_pyapi.PyCapsule_New.restype = ctypes.py_object\n");
    s.push_str("_pyapi.PyCapsule_IsValid.argtypes = [ctypes.py_object, ctypes.c_char_p]\n");
    s.push_str("_pyapi.PyCapsule_IsValid.restype = ctypes.c_int\n");
    s.push_str("_pyapi.PyCapsule_GetPointer.argtypes = [ctypes.py_object, ctypes.c_char_p]\n");
    s.push_str("_pyapi.PyCapsule_GetPointer.restype = ctypes.c_void_p\n\n");

    s.push_str("class SchrimpTensor:\n");
    s.push_str("    '''Zero-copy DLPack producer compatible with np.from_dlpack() and torch.from_dlpack().'''\n");
    s.push_str("    def __init__(self, length: int, fill: float = 0.0):\n");
    s.push_str("        self._ptr = _lib.schrimp_dlpack_new_f32(length, float(fill))\n");
    s.push_str("        self.data_ptr = int(_lib.schrimp_dlpack_data_ptr(self._ptr))\n");
    s.push_str("        self._exported = False\n");
    s.push_str("    def __del__(self):\n");
    s.push_str("        if not getattr(self, '_exported', True) and getattr(self, '_ptr', None):\n");
    s.push_str("            _lib.schrimp_dlpack_free_v08(self._ptr)\n");
    s.push_str("            self._ptr = None\n");
    s.push_str("    def __dlpack_device__(self):\n");
    s.push_str("        return (1, 0)  # (kDLCPU, 0)\n");
    s.push_str("    def __dlpack__(self, stream=None, max_version=None, dl_device=None, copy=None):\n");
    s.push_str("        if self._exported:\n");
    s.push_str("            raise RuntimeError('SchrimpTensor DLPack buffer already transferred (MVS single-owner)')\n");
    s.push_str("        self._exported = True\n");
    s.push_str("        return _pyapi.PyCapsule_New(self._ptr, _DLTENSOR_NAME, None)\n\n");

    s.push_str("def scale_inplace_dlpack(tensor_obj, scale: float):\n");
    s.push_str("    '''Zero-copy mutating consumer for any NumPy ndarray or PyTorch Tensor supporting __dlpack__.'''\n");
    s.push_str("    cap = tensor_obj.__dlpack__()\n");
    s.push_str("    if not _pyapi.PyCapsule_IsValid(cap, _DLTENSOR_NAME):\n");
    s.push_str("        raise ValueError('expected valid dltensor PyCapsule')\n");
    s.push_str("    ptr = _pyapi.PyCapsule_GetPointer(cap, _DLTENSOR_NAME)\n");
    s.push_str("    rc = _lib.schrimp_dlpack_scale_inplace_f32(ptr, float(scale))\n");
    s.push_str("    if rc != 0:\n");
    s.push_str("        raise ValueError(f'Schrimp DLPack kernel error code {rc}')\n");
    s.push_str("    return tensor_obj\n\n");

    s.push_str(bindings);
    s.push_str(&format!("EXPORTED_FNS = {:?}\n", exported));
    s.push_str(&format!("TORCH_OPS = {:?}\n\n", torch_ops));

    s.push_str("# Optional @torch_op torch.compile-safe custom_op registration\n");
    s.push_str("try:\n");
    s.push_str("    import torch as _torch\n");
    s.push_str(&format!("    @_torch.library.custom_op('schrimp::{}__scale_f32', mutates_args=())\n", pkg_name));
    s.push_str("    def torch_scale_f32(x: _torch.Tensor, scale: float) -> _torch.Tensor:\n");
    s.push_str("        out = x.contiguous().clone()\n");
    s.push_str("        scale_inplace_dlpack(out, scale)\n");
    s.push_str("        return out\n");
    s.push_str("    @torch_scale_f32.register_fake\n");
    s.push_str("    def _fake_scale_f32(x: _torch.Tensor, scale: float) -> _torch.Tensor:\n");
    s.push_str("        return _torch.empty_like(x)\n");
    s.push_str("except Exception:\n");
    s.push_str("    pass\n");
    s
}
