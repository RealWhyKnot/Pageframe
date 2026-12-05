use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use vello::{AaConfig, AaSupport, Renderer as VelloRenderer, RendererOptions};
use wgpu::{Features, Instance, Limits, PipelineCache, Surface};
use wgpu_context::DeviceHandle;

use crate::DEFAULT_THREADS;
use crate::backends::{BackendChoice, create_instance};
use crate::window_renderer::VelloRendererOptions;

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) struct WeakList<T>(Vec<Weak<T>>);

impl<T> WeakList<T> {
    pub(crate) const fn new() -> Self {
        Self(Vec::new())
    }

    pub(crate) fn find_or_insert_with(
        &mut self,
        matches: impl Fn(&T) -> bool,
        make: impl FnOnce() -> T,
    ) -> Arc<T> {
        match self.try_find_or_insert_with(matches, || Ok::<_, std::convert::Infallible>(make())) {
            Ok(value) => value,
            Err(never) => match never {},
        }
    }

    fn try_find_or_insert_with<E>(
        &mut self,
        matches: impl Fn(&T) -> bool,
        make: impl FnOnce() -> Result<T, E>,
    ) -> Result<Arc<T>, E> {
        self.0.retain(|entry| entry.strong_count() > 0);
        if let Some(found) = self
            .0
            .iter()
            .filter_map(Weak::upgrade)
            .find(|entry| matches(entry))
        {
            return Ok(found);
        }
        let made = Arc::new(make()?);
        self.0.push(Arc::downgrade(&made));
        Ok(made)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn find_live(&self, matches: impl Fn(&T) -> bool) -> Option<Arc<T>> {
        self.0
            .iter()
            .filter_map(Weak::upgrade)
            .find(|entry| matches(entry))
    }

    #[cfg(test)]
    pub(crate) fn live(&self) -> usize {
        self.0
            .iter()
            .filter(|entry| entry.strong_count() > 0)
            .count()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PoolKey {
    pub(crate) backends: BackendChoice,
    pub(crate) features: Features,
    pub(crate) limits: Option<Limits>,
}

impl PoolKey {
    pub(crate) fn from_options(config: &VelloRendererOptions, backends: BackendChoice) -> Self {
        Self {
            backends,
            features: config.features.unwrap_or_default()
                | Features::CLEAR_TEXTURE
                | Features::PIPELINE_CACHE,
            limits: config.limits.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RendererKey {
    pub(crate) antialiasing: AaConfig,
    pub(crate) pipeline_cache: Option<PipelineCache>,
}

impl RendererKey {
    pub(crate) fn from_options(config: &VelloRendererOptions) -> Self {
        Self {
            antialiasing: config.antialiasing_method,
            pipeline_cache: config.pipeline_cache.clone(),
        }
    }
}

pub(crate) fn antialiasing_support(method: AaConfig) -> AaSupport {
    std::iter::once(method).collect()
}

pub(crate) type Registry = Mutex<WeakList<DevicePool>>;

#[cfg(not(target_arch = "wasm32"))]
static POOLS: Registry = Mutex::new(WeakList::new());

pub(crate) struct SharedRenderer {
    key: RendererKey,
    pub(crate) vello: Mutex<VelloRenderer>,
}

impl SharedRenderer {
    fn new(handle: &DeviceHandle, key: RendererKey) -> Result<Self, vello::Error> {
        #[cfg(not(target_arch = "wasm32"))]
        let persistent_cache = if key.pipeline_cache.is_none() {
            crate::pipeline_cache::PersistentPipelineCache::load(
                &handle.device,
                &handle.adapter,
                key.antialiasing,
            )
        } else {
            None
        };

        #[cfg(not(target_arch = "wasm32"))]
        let pipeline_cache = key
            .pipeline_cache
            .clone()
            .or_else(|| persistent_cache.as_ref().map(|cache| cache.cache().clone()));

        #[cfg(target_arch = "wasm32")]
        let pipeline_cache = key.pipeline_cache.clone();

        let vello = VelloRenderer::new(
            &handle.device,
            RendererOptions {
                antialiasing_support: antialiasing_support(key.antialiasing),
                use_cpu: false,
                num_init_threads: DEFAULT_THREADS,
                pipeline_cache,
            },
        )?;

        #[cfg(not(target_arch = "wasm32"))]
        if let Some(persistent) = persistent_cache {
            persistent.save();
        }

        Ok(Self {
            key,
            vello: Mutex::new(vello),
        })
    }
}

#[derive(Clone)]
pub(crate) struct PooledHandle {
    pub(crate) handle: DeviceHandle,
    lost: Arc<AtomicBool>,
}

impl PooledHandle {
    pub(crate) fn watch(handle: DeviceHandle) -> Self {
        let lost = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&lost);
        handle
            .device
            .set_device_lost_callback(move |_, _| flag.store(true, Ordering::Release));
        let warned = AtomicBool::new(false);
        handle.device.on_uncaptured_error(Arc::new(move |error| {
            if !warned.swap(true, Ordering::Relaxed) {
                tracing::warn!(%error, "Vello GPU device reported an error");
            }
        }));
        Self { handle, lost }
    }

    pub(crate) fn is_usable(&self) -> bool {
        !self.lost.load(Ordering::Acquire)
    }
}

struct PooledDevice {
    device: PooledHandle,
    renderers: WeakList<SharedRenderer>,
}

impl PooledDevice {
    fn is_usable(&self) -> bool {
        self.device.is_usable()
    }
}

pub(crate) struct DevicePool {
    key: Option<PoolKey>,
    instance: Instance,
    devices: Mutex<Vec<PooledDevice>>,
}

impl DevicePool {
    fn new(instance: Instance, key: Option<PoolKey>) -> Self {
        Self {
            key,
            instance,
            devices: Mutex::new(Vec::new()),
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn shared(key: PoolKey) -> Arc<Self> {
        Self::shared_in(&POOLS, key)
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn shared(key: PoolKey) -> Arc<Self> {
        thread_local! {
            static POOLS: Registry = const { Mutex::new(WeakList::new()) };
        }
        POOLS.with(|registry| Self::shared_in(registry, key))
    }

    pub(crate) fn shared_in(registry: &Registry, key: PoolKey) -> Arc<Self> {
        lock(registry).find_or_insert_with(
            |pool| pool.key.as_ref() == Some(&key),
            || Self::new(create_instance(key.backends.primary), Some(key.clone())),
        )
    }

    pub(crate) fn instance(&self) -> &Instance {
        &self.instance
    }

    pub(crate) fn for_instance(self: &Arc<Self>, instance: Instance) -> Arc<Self> {
        if instance == self.instance {
            Arc::clone(self)
        } else {
            Arc::new(Self::new(instance, None))
        }
    }

    pub(crate) fn compatible_device(&self, surface: &Surface<'_>) -> Option<PooledHandle> {
        let mut devices = lock(&self.devices);
        devices.retain(PooledDevice::is_usable);
        devices
            .iter()
            .find(|pooled| pooled.device.handle.adapter.is_surface_supported(surface))
            .map(|pooled| pooled.device.clone())
    }

    pub(crate) fn attach(
        &self,
        device: PooledHandle,
        surface: &Surface<'_>,
        key: &RendererKey,
    ) -> Result<(PooledHandle, Arc<SharedRenderer>), vello::Error> {
        let mut devices = lock(&self.devices);
        devices.retain(PooledDevice::is_usable);
        let index = devices
            .iter()
            .position(|pooled| pooled.device.handle.device == device.handle.device)
            .or_else(|| {
                devices.iter().position(|pooled| {
                    let adapter = &pooled.device.handle.adapter;
                    adapter.is_surface_supported(surface)
                })
            })
            .unwrap_or_else(|| {
                devices.push(PooledDevice {
                    device,
                    renderers: WeakList::new(),
                });
                devices.len() - 1
            });
        let pooled = &mut devices[index];
        let renderer = pooled.renderers.try_find_or_insert_with(
            |renderer| renderer.key == *key,
            || SharedRenderer::new(&pooled.device.handle, key.clone()),
        )?;
        Ok((pooled.device.clone(), renderer))
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn any_usable_device(&self) -> Option<PooledHandle> {
        let mut devices = lock(&self.devices);
        devices.retain(PooledDevice::is_usable);
        devices.first().map(|pooled| pooled.device.clone())
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn has_live_warm_device(key: &PoolKey) -> bool {
        let pool = lock(&POOLS).find_live(|pool| pool.key.as_ref() == Some(key));
        pool.is_some_and(|pool| pool.any_usable_device().is_some())
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn attach_headless(
        &self,
        device: PooledHandle,
        key: &RendererKey,
    ) -> Result<(PooledHandle, Arc<SharedRenderer>), vello::Error> {
        let mut devices = lock(&self.devices);
        devices.retain(PooledDevice::is_usable);
        let index = devices
            .iter()
            .position(|pooled| pooled.device.handle.device == device.handle.device)
            .unwrap_or_else(|| {
                devices.push(PooledDevice {
                    device,
                    renderers: WeakList::new(),
                });
                devices.len() - 1
            });
        let pooled = &mut devices[index];
        let renderer = pooled.renderers.try_find_or_insert_with(
            |renderer| renderer.key == *key,
            || SharedRenderer::new(&pooled.device.handle, key.clone()),
        )?;
        Ok((pooled.device.clone(), renderer))
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn warm_headless(options: VelloRendererOptions) -> Option<PrewarmedResources> {
        let backends = BackendChoice::from_env();
        let pool_key = PoolKey::from_options(&options, backends);
        let renderer_key = RendererKey::from_options(&options);
        let pool = Self::shared(pool_key.clone());
        let (pool, device) = if let Some(device) = pool.any_usable_device() {
            (pool, device)
        } else {
            let primary = pollster::block_on(DeviceHandle::new_from_compatible_surface(
                pool.instance().clone(),
                None,
                Some(pool_key.features),
                pool_key.limits.clone(),
            ));
            let device_handle = match (primary, pool_key.backends.fallback) {
                (Ok(handle), _) => handle,
                (Err(primary_err), Some(fallback_backends)) => {
                    let fallback_instance = create_instance(fallback_backends);
                    match pollster::block_on(DeviceHandle::new_from_compatible_surface(
                        fallback_instance,
                        None,
                        Some(pool_key.features),
                        pool_key.limits.clone(),
                    )) {
                        Ok(handle) => handle,
                        Err(fallback_err) => {
                            tracing::debug!(
                                ?primary_err,
                                ?fallback_err,
                                "GPU prewarm failed on primary and fallback backends"
                            );
                            return None;
                        }
                    }
                }
                (Err(error), None) => {
                    tracing::debug!(?error, "GPU prewarm device init failed");
                    return None;
                }
            };
            let pool = pool.for_instance(device_handle.instance.clone());
            (pool, PooledHandle::watch(device_handle))
        };
        let (_device, renderer) = match pool.attach_headless(device, &renderer_key) {
            Ok(attached) => attached,
            Err(error) => {
                tracing::debug!(%error, "GPU prewarm renderer init failed");
                return None;
            }
        };
        Some(PrewarmedResources {
            pool_key,
            pool,
            _renderer: renderer,
        })
    }

    #[cfg(test)]
    pub(crate) fn device_count(&self) -> usize {
        lock(&self.devices).len()
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct PrewarmedResources {
    pub(crate) pool_key: PoolKey,
    pub(crate) pool: Arc<DevicePool>,
    pub(crate) _renderer: Arc<SharedRenderer>,
}

#[cfg(not(target_arch = "wasm32"))]
struct PrewarmJob<K, T> {
    key: K,
    handle: std::thread::JoinHandle<Option<T>>,
}

#[cfg(not(target_arch = "wasm32"))]
struct PrewarmController<K, T> {
    job: Mutex<Option<PrewarmJob<K, T>>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl<K: PartialEq + Send + 'static, T: Send + 'static> PrewarmController<K, T> {
    const fn new() -> Self {
        Self {
            job: Mutex::new(None),
        }
    }

    fn start(&self, key: K, worker: impl FnOnce() -> Option<T> + Send + 'static) -> bool {
        let mut guard = lock(&self.job);
        if guard.is_some() {
            return false;
        }
        match std::thread::Builder::new()
            .name(String::from("pageframe-gpu-prewarm"))
            .spawn(worker)
        {
            Ok(handle) => {
                *guard = Some(PrewarmJob { key, handle });
                true
            }
            Err(error) => {
                tracing::debug!(%error, "failed to spawn GPU prewarm thread");
                false
            }
        }
    }

    fn claim(&self, key: &K) -> Option<T> {
        let job = {
            let mut guard = lock(&self.job);
            let matches = guard.as_ref().is_some_and(|entry| entry.key == *key);
            if matches { guard.take() } else { None }
        }?;
        match job.handle.join() {
            Ok(result) => result,
            Err(_) => {
                tracing::warn!("GPU prewarm thread panicked");
                None
            }
        }
    }

    fn clear(&self) {
        let dropped = lock(&self.job).take();
        drop(dropped);
    }
}

#[cfg(not(target_arch = "wasm32"))]
static PREWARM_STATE: PrewarmController<PoolKey, PrewarmedResources> = PrewarmController::new();

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn start_prewarm(options: VelloRendererOptions) {
    let backends = BackendChoice::from_env();
    let pool_key = PoolKey::from_options(&options, backends);
    if DevicePool::has_live_warm_device(&pool_key) {
        return;
    }
    PREWARM_STATE.start(pool_key, move || DevicePool::warm_headless(options));
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn claim_prewarm(pool_key: &PoolKey) -> Option<PrewarmedResources> {
    PREWARM_STATE
        .claim(pool_key)
        .filter(|warmed| warmed.pool_key == *pool_key)
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn clear_prewarm() {
    PREWARM_STATE.clear();
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[test]
    fn only_the_configured_antialiasing_method_is_compiled() {
        assert_eq!(
            antialiasing_support(AaConfig::Msaa16),
            AaSupport {
                area: false,
                msaa8: false,
                msaa16: true,
            }
        );
        assert_eq!(antialiasing_support(AaConfig::Area), AaSupport::area_only());
    }

    #[test]
    fn a_live_matching_entry_is_reused_without_making_another() {
        let mut list = WeakList::new();
        let first = list.find_or_insert_with(|value: &u32| *value == 1, || 1);
        let made = Cell::new(false);
        let again = list.find_or_insert_with(
            |value| *value == 1,
            || {
                made.set(true);
                1
            },
        );
        assert!(Arc::ptr_eq(&first, &again));
        assert!(!made.get());
        assert_eq!(list.live(), 1);
    }

    #[test]
    fn an_entry_that_does_not_match_is_never_shared() {
        let mut list = WeakList::new();
        let first = list.find_or_insert_with(|value: &u32| *value == 1, || 1);
        let other = list.find_or_insert_with(|value| *value == 2, || 2);
        assert!(!Arc::ptr_eq(&first, &other));
        assert_eq!((*first, *other), (1, 2));
        assert_eq!(list.live(), 2);
    }

    #[test]
    fn the_list_keeps_nothing_alive_once_the_last_user_drops_it() {
        let mut list = WeakList::new();
        let first = list.find_or_insert_with(|value: &Vec<u8>| value.len() == 3, || vec![0; 3]);
        let weak = Arc::downgrade(&first);
        let second = list.find_or_insert_with(|value| value.len() == 3, Vec::new);
        drop(first);
        assert!(weak.upgrade().is_some());
        drop(second);
        assert!(weak.upgrade().is_none());
        assert_eq!(list.live(), 0);
        let made = Cell::new(false);
        let rebuilt = list.find_or_insert_with(
            |value| value.len() == 3,
            || {
                made.set(true);
                vec![1; 3]
            },
        );
        assert!(made.get());
        assert_eq!(*rebuilt, vec![1; 3]);
        assert_eq!(list.0.len(), 1);
    }

    #[test]
    fn renderer_keys_only_match_the_same_antialiasing_and_pipeline_cache() {
        let key = |antialiasing| RendererKey {
            antialiasing,
            pipeline_cache: None,
        };
        assert_eq!(key(AaConfig::Msaa16), key(AaConfig::Msaa16));
        assert_ne!(key(AaConfig::Msaa16), key(AaConfig::Area));
        assert_ne!(key(AaConfig::Msaa16), key(AaConfig::Msaa8));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn prewarm_controller_is_idempotent_keyed_and_releases_on_claim_or_clear() {
        use std::sync::atomic::AtomicUsize;

        let controller: PrewarmController<u32, Arc<u32>> = PrewarmController::new();
        let runs = Arc::new(AtomicUsize::new(0));
        let first_runs = Arc::clone(&runs);
        assert!(controller.start(1, move || {
            first_runs.fetch_add(1, Ordering::SeqCst);
            Some(Arc::new(42))
        }));
        let second_runs = Arc::clone(&runs);
        assert!(!controller.start(1, move || {
            second_runs.fetch_add(1, Ordering::SeqCst);
            Some(Arc::new(99))
        }));

        // Mismatched key does not steal or consume the prewarmed job.
        assert!(controller.claim(&2).is_none());

        // Matching key joins and claims the prewarmed resource once.
        let claimed = controller.claim(&1).expect("prewarmed value");
        assert_eq!(*claimed, 42);
        assert_eq!(Arc::strong_count(&claimed), 1);
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        assert!(controller.claim(&1).is_none());

        // Clearing releases an unclaimed job cleanly.
        assert!(controller.start(3, || Some(Arc::new(7))));
        controller.clear();
        assert!(controller.claim(&3).is_none());

        // Panicking worker returns None without poisoning the controller.
        assert!(controller.start(4, || panic!("simulated prewarm panic")));
        assert!(controller.claim(&4).is_none());
        assert!(controller.start(5, || Some(Arc::new(11))));
        assert_eq!(*controller.claim(&5).expect("fresh prewarm after panic"), 11);
    }
}
