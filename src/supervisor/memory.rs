//! The two memory readings a start can depend on, both from Windows itself:
//! available physical memory, and dedicated GPU memory in use on the adapter
//! that has the most of it. Windows keeps the GPU figure for every vendor. A
//! value that is missing or inconsistent is an error, never a zero.
use anyhow::{Result, bail};
use std::{collections::HashMap, ffi::c_void};
use windows_sys::{
    Win32::System::{
        Performance::{
            PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE_ITEM_W,
            PDH_FMT_LARGE, PDH_HQUERY, PDH_MORE_DATA, PdhAddEnglishCounterW, PdhCloseQuery,
            PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhOpenQueryW,
        },
        SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
    },
    core::GUID,
};

const MIB: u64 = 1024 * 1024;

pub(super) fn available_ram_mib() -> Result<u64> {
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    if unsafe { GlobalMemoryStatusEx(&mut status) } == 0 || status.ullTotalPhys == 0 {
        bail!("Available memory is unknown");
    }
    Ok(status.ullAvailPhys / MIB)
}

pub(super) fn gpu_used_mib() -> Result<u64> {
    let luid = largest_adapter()?;
    used_by(luid, &dedicated_usage()?)
}

/// An adapter's locally unique id: high and low part.
type Luid = (u32, u32);

/// One adapter can report several physical parts; they belong together.
fn used_by((high, low): Luid, instances: &[(String, i64)]) -> Result<u64> {
    let prefix = format!("luid_0x{high:08x}_0x{low:08x}_");
    let mut used = None;
    for (name, bytes) in instances {
        if name.to_ascii_lowercase().starts_with(&prefix) {
            let Ok(bytes) = u64::try_from(*bytes) else {
                bail!("GPU memory use is unknown");
            };
            used = Some(used.unwrap_or(0) + bytes);
        }
    }
    // Rounded up, so a limit is never undercut by rounding.
    match used {
        Some(used) => Ok(used.div_ceil(MIB)),
        None => bail!("Windows reports no memory use for the GPU"),
    }
}

struct Query(PDH_HQUERY);
impl Drop for Query {
    fn drop(&mut self) {
        unsafe {
            PdhCloseQuery(self.0);
        }
    }
}
/// Dedicated bytes in use per adapter instance.
fn dedicated_usage() -> Result<Vec<(String, i64)>> {
    let mut raw = std::ptr::null_mut();
    if unsafe { PdhOpenQueryW(std::ptr::null(), 0, &mut raw) } != 0 {
        bail!("GPU memory counters are unavailable");
    }
    let query = Query(raw);
    let path = crate::wide(r"\GPU Adapter Memory(*)\Dedicated Usage");
    let mut counter = std::ptr::null_mut();
    if unsafe { PdhAddEnglishCounterW(query.0, path.as_ptr(), 0, &mut counter) } != 0
        || unsafe { PdhCollectQueryData(query.0) } != 0
    {
        bail!("GPU memory counters are unavailable");
    }
    let (mut bytes, mut count) = (0u32, 0u32);
    let status = unsafe {
        PdhGetFormattedCounterArrayW(
            counter,
            PDH_FMT_LARGE,
            &mut bytes,
            &mut count,
            std::ptr::null_mut(),
        )
    };
    if status != PDH_MORE_DATA || bytes == 0 || bytes > 1024 * 1024 {
        bail!("GPU memory counters are unavailable");
    }
    // The names live behind the items in the same buffer.
    let mut buffer = vec![0u64; (bytes as usize).div_ceil(size_of::<u64>())];
    let items = buffer.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
    if unsafe {
        PdhGetFormattedCounterArrayW(counter, PDH_FMT_LARGE, &mut bytes, &mut count, items)
    } != 0
        || count as usize * size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>()
            > buffer.len() * size_of::<u64>()
    {
        bail!("GPU memory counters are unavailable");
    }
    let mut usage = Vec::with_capacity(count as usize);
    for index in 0..count as usize {
        let item = unsafe { &*items.add(index) };
        if ![PDH_CSTATUS_VALID_DATA, PDH_CSTATUS_NEW_DATA].contains(&item.FmtValue.CStatus) {
            bail!("A GPU memory counter has no valid value");
        }
        let name = unsafe {
            let length = (0..).take_while(|at| *item.szName.add(*at) != 0).count();
            String::from_utf16_lossy(std::slice::from_raw_parts(item.szName, length))
        };
        usage.push((name, unsafe { item.FmtValue.Anonymous.largeValue }));
    }
    Ok(usage)
}

// --- DXGI, only to learn which adapter has the most dedicated memory -------

#[link(name = "dxgi")]
unsafe extern "system" {
    fn CreateDXGIFactory1(interface: *const GUID, factory: *mut *mut c_void) -> i32;
}
const IDXGI_FACTORY1: GUID = GUID::from_u128(0x770aae78_f26f_4dba_a829_253c83d1b387);
const DXGI_ERROR_NOT_FOUND: i32 = 0x887A_0002_u32 as i32;
const DXGI_ADAPTER_FLAG_SOFTWARE: u32 = 2;
/// Method positions in the documented interfaces (dxgi.h).
const RELEASE: usize = 2;
const ENUM_ADAPTERS1: usize = 12;
const GET_DESC1: usize = 10;

/// `DXGI_ADAPTER_DESC1`.
#[repr(C)]
struct AdapterDescription {
    description: [u16; 128],
    vendor: u32,
    device: u32,
    subsystem: u32,
    revision: u32,
    dedicated_video_memory: usize,
    dedicated_system_memory: usize,
    shared_system_memory: usize,
    luid_low: u32,
    luid_high: i32,
    flags: u32,
}
/// One owned COM reference.
struct Com(*mut c_void);
impl Com {
    /// # Safety
    /// `index` must name a method of the object's interface with signature `F`.
    unsafe fn method<F: Copy>(&self, index: usize) -> F {
        const { assert!(size_of::<F>() == size_of::<*const c_void>()) };
        unsafe {
            let table = *self.0.cast::<*const *const c_void>();
            std::mem::transmute_copy(&*table.add(index))
        }
    }
}
impl Drop for Com {
    fn drop(&mut self) {
        unsafe {
            self.method::<unsafe extern "system" fn(*mut c_void) -> u32>(RELEASE)(self.0);
        }
    }
}

fn largest_adapter() -> Result<Luid> {
    let mut raw = std::ptr::null_mut();
    if unsafe { CreateDXGIFactory1(&IDXGI_FACTORY1, &mut raw) } < 0 || raw.is_null() {
        bail!("The graphics adapters are unknown");
    }
    let factory = Com(raw);
    let mut adapters = HashMap::new();
    for index in 0..64u32 {
        let mut raw = std::ptr::null_mut();
        let status = unsafe {
            factory.method::<unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32>(
                ENUM_ADAPTERS1,
            )(factory.0, index, &mut raw)
        };
        if status == DXGI_ERROR_NOT_FOUND {
            break;
        }
        if status < 0 || raw.is_null() {
            bail!("The graphics adapters are unknown");
        }
        let adapter = Com(raw);
        let mut description: AdapterDescription = unsafe { std::mem::zeroed() };
        if unsafe {
            adapter
                .method::<unsafe extern "system" fn(*mut c_void, *mut AdapterDescription) -> i32>(
                    GET_DESC1,
                )(adapter.0, &mut description)
        } < 0
        {
            bail!("A graphics adapter could not be read");
        }
        if description.flags & DXGI_ADAPTER_FLAG_SOFTWARE == 0 {
            adapters.insert(
                (description.luid_high as u32, description.luid_low),
                description.dedicated_video_memory,
            );
        }
    }
    adapters
        .into_iter()
        .filter(|(_, memory)| *memory > 0)
        .max_by_key(|(luid, memory)| (*memory, std::cmp::Reverse(*luid)))
        .map(|(luid, _)| luid)
        .ok_or_else(|| anyhow::anyhow!("No graphics adapter has dedicated memory"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn use_is_summed_for_one_adapter_only_and_never_guessed() {
        let usage = [
            ("luid_0x00000000_0x0000D1A5_phys_0".to_owned(), 3 * 1048576),
            ("luid_0x00000000_0x0000D1A5_phys_1".to_owned(), 1),
            (
                "luid_0x00000000_0x0000BEEF_phys_0".to_owned(),
                900 * 1048576,
            ),
        ];
        assert_eq!(used_by((0, 0xD1A5), &usage).unwrap(), 4);
        assert!(used_by((1, 0xD1A5), &usage).is_err());
        assert!(used_by((0, 1), &[("luid_0x00000000_0x00000001_phys_0".into(), -1)]).is_err());
    }

    #[test]
    fn available_memory_is_read_from_windows() {
        assert!(available_ram_mib().unwrap() > 0);
    }

    /// Prints the reading for comparison with the vendor's own tool.
    #[test]
    #[ignore = "needs a GPU with dedicated memory"]
    fn gpu_memory_in_use_on_this_computer() {
        println!("{} MiB", gpu_used_mib().unwrap());
    }
}
