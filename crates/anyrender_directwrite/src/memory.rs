use peniko::Blob;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering, fence};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteFactory, IDWriteFactory5, IDWriteFontFile, IDWriteInMemoryFontFileLoader,
};
use windows::core::{GUID, HRESULT, IUnknown, IUnknown_Vtbl, Interface};

const MAX_FILES: usize = 128;
const FILE_EVICT_TARGET: usize = MAX_FILES * 3 / 4;

const S_OK: HRESULT = HRESULT(0);
const E_NOINTERFACE: HRESULT = HRESULT(0x8000_4002_u32.cast_signed());
const E_POINTER: HRESULT = HRESULT(0x8000_4003_u32.cast_signed());

#[repr(C)]
struct BlobOwner {
    vtable: &'static IUnknown_Vtbl,
    ref_count: AtomicU32,
    _blob: Blob<u8>,
}

const BLOB_OWNER_VTABLE: IUnknown_Vtbl = IUnknown_Vtbl {
    QueryInterface: query_interface,
    AddRef: add_ref,
    Release: release,
};

impl BlobOwner {
    fn into_unknown(blob: Blob<u8>) -> IUnknown {
        let raw = Box::into_raw(Box::new(Self {
            vtable: &BLOB_OWNER_VTABLE,
            ref_count: AtomicU32::new(1),
            _blob: blob,
        }))
        .cast::<c_void>();
        // SAFETY: `raw` is a `#[repr(C)]` `BlobOwner` starting with `IUnknown_Vtbl` and refcount 1; `IUnknown` takes ownership.
        unsafe { IUnknown::from_raw(raw) }
    }
}

unsafe extern "system" fn query_interface(
    this: *mut c_void,
    iid: *const GUID,
    interface: *mut *mut c_void,
) -> HRESULT {
    if interface.is_null() {
        return E_POINTER;
    }
    if iid.is_null() {
        // SAFETY: `interface` was checked non-null and COM callers pass a writable out-pointer.
        unsafe {
            *interface = ptr::null_mut();
        }
        return E_POINTER;
    }
    // SAFETY: `iid` was checked non-null and points to a valid `GUID` for the call.
    let requested = unsafe { *iid };
    if requested == IUnknown::IID {
        // SAFETY: `this` is a valid `BlobOwner` pointer provided by COM.
        let _ = unsafe { add_ref(this) };
        // SAFETY: `interface` was checked non-null and COM callers pass a writable out-pointer.
        unsafe {
            *interface = this;
        }
        S_OK
    } else {
        // SAFETY: `interface` was checked non-null and COM callers pass a writable out-pointer.
        unsafe {
            *interface = ptr::null_mut();
        }
        E_NOINTERFACE
    }
}

const MAX_REF_COUNT: u32 = 0x7fff_ffff;

unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
    // SAFETY: `this` is a live `#[repr(C)]` `BlobOwner` allocated by `BlobOwner::into_unknown`.
    let owner = unsafe { &*this.cast::<BlobOwner>() };
    let previous = owner.ref_count.fetch_add(1, Ordering::Relaxed);
    if previous >= MAX_REF_COUNT {
        std::process::abort();
    }
    previous + 1
}

unsafe extern "system" fn release(this: *mut c_void) -> u32 {
    let owner_ptr = this.cast::<BlobOwner>();
    // SAFETY: `owner_ptr` is a live `#[repr(C)]` `BlobOwner` with at least one outstanding reference.
    let previous = unsafe { (*owner_ptr).ref_count.fetch_sub(1, Ordering::Release) };
    let remaining = previous - 1;
    if remaining == 0 {
        fence(Ordering::Acquire);
        // SAFETY: Zero refcount with acquire fence gives exclusive ownership of the boxed `BlobOwner`.
        unsafe {
            drop(Box::from_raw(owner_ptr));
        }
    }
    remaining
}

struct Registration {
    factory: IDWriteFactory,
    loader: IDWriteInMemoryFontFileLoader,
}

impl Drop for Registration {
    fn drop(&mut self) {
        // SAFETY: This factory registered the loader and both references remain live during removal.
        unsafe {
            let _ = self.factory.UnregisterFontFileLoader(&self.loader);
        }
    }
}

pub(super) struct MemoryFile {
    pub(super) file: IDWriteFontFile,
}

struct MemoryEntry {
    file: Rc<MemoryFile>,
    last_used: u64,
}

pub(super) struct MemoryFiles {
    files: HashMap<u64, MemoryEntry>,
    tick: u64,
    registration: Option<Registration>,
    factory: IDWriteFactory,
}

impl MemoryFiles {
    pub(super) fn new(factory: IDWriteFactory) -> Self {
        let registration = register_loader(&factory);
        Self {
            files: HashMap::new(),
            tick: 0,
            registration,
            factory,
        }
    }

    pub(super) fn factory(&self) -> &IDWriteFactory {
        &self.factory
    }

    pub(super) fn file(&mut self, blob: &Blob<u8>) -> Option<Rc<MemoryFile>> {
        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;
        if let Some(entry) = self.files.get_mut(&blob.id()) {
            entry.last_used = tick;
            return Some(Rc::clone(&entry.file));
        }
        if self.files.len() >= MAX_FILES {
            evict_oldest(&mut self.files, FILE_EVICT_TARGET);
        }
        let registration = self.registration.as_ref()?;
        let file = Rc::new(create_file(&self.factory, &registration.loader, blob)?);
        self.files.insert(
            blob.id(),
            MemoryEntry {
                file: Rc::clone(&file),
                last_used: tick,
            },
        );
        Some(file)
    }
}

fn register_loader(factory: &IDWriteFactory) -> Option<Registration> {
    let factory5 = factory.cast::<IDWriteFactory5>().ok()?;
    // SAFETY: The live factory creates and registers the loader returned by DirectWrite.
    let loader = unsafe {
        let loader = factory5.CreateInMemoryFontFileLoader().ok()?;
        factory.RegisterFontFileLoader(&loader).ok()?;
        loader
    };
    Some(Registration {
        factory: factory.clone(),
        loader,
    })
}

fn evict_oldest(files: &mut HashMap<u64, MemoryEntry>, target_len: usize) {
    let remove_count = files.len().saturating_sub(target_len);
    if remove_count == 0 {
        return;
    }
    let mut stamps: Vec<u64> = files.values().map(|entry| entry.last_used).collect();
    let (_, &mut cutoff, _) = stamps.select_nth_unstable(remove_count - 1);
    files.retain(|_, entry| entry.last_used > cutoff);
}

fn create_file(
    factory: &IDWriteFactory,
    loader: &IDWriteInMemoryFontFileLoader,
    blob: &Blob<u8>,
) -> Option<MemoryFile> {
    if blob.is_empty() {
        return None;
    }
    let size = u32::try_from(blob.len()).ok()?;
    let data_ptr = blob.as_ref().as_ptr();
    let owner = BlobOwner::into_unknown(blob.clone());
    // SAFETY: `owner` keeps `blob` alive at `data_ptr` for `size` bytes until DirectWrite releases it.
    let file =
        unsafe { loader.CreateInMemoryFontFileReference(factory, data_ptr.cast(), size, &owner) }
            .ok()?;
    Some(MemoryFile { file })
}
