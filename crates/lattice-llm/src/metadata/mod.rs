// Copyright 2026 Ast Rin
// SPDX-License-Identifier: Apache-2.0

//! 按 catalog 选择元数据来源，再叠加 providers.toml 中的手写值。

use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, RwLock},
    time::{Duration, SystemTime},
};

use serde::{Deserialize, Serialize};

use crate::provider::{ModelMetadata, Provider, config::ProviderRegistry};
use lattice_conversation::{Effort, InputModality};

pub(crate) mod chatgpt;
pub(crate) mod fetch;
pub use chatgpt::ChatgptCatalogState;
pub use fetch::{MetadataError, MetadataRefreshControl, fetch_snapshot};

/// 正式元数据源。
pub const MODELS_URL: &str = "https://models.dev/api.json";

/// 每次自动触发都按当前完整配置决定是否刷新；无效配置不发起网络请求。
pub fn metadata_auto_refresh_enabled(config_dir: &Path) -> Result<bool, MetadataError> {
    ProviderRegistry::load(config_dir.join("providers.toml"))
        .map(|registry| registry.auto_refresh_enabled())
        .map_err(|error| MetadataError::Configuration(error.to_string()))
}

const SNAPSHOT: &[u8] = include_bytes!("snapshot.json");
#[cfg(test)]
pub(crate) const BUILTIN_SNAPSHOT_BYTES: &[u8] = SNAPSHOT;
static BUILTIN_SNAPSHOT: LazyLock<Arc<Catalog>> = LazyLock::new(|| {
    Arc::new(Catalog::parse(SNAPSHOT).expect("built-in model metadata snapshot must be valid"))
});

/// 近期修改窗口：防止等长原地覆盖在文件系统粗粒度 mtime 下命中旧缓存。
const RACY_MTIME_WINDOW: Duration = Duration::from_secs(1);

#[cfg(test)]
pub(crate) mod test_hooks {
    use std::{
        cell::Cell,
        collections::HashMap,
        path::{Path, PathBuf},
        sync::{LazyLock, Mutex},
    };

    thread_local! {
        static MODEL_CLONES: Cell<usize> = const { Cell::new(0) };
    }

    static CACHE_PARSES: LazyLock<Mutex<HashMap<PathBuf, usize>>> = LazyLock::new(Mutex::default);

    #[derive(Debug, Default)]
    pub(super) struct ModelCloneTracker;

    impl Clone for ModelCloneTracker {
        fn clone(&self) -> Self {
            MODEL_CLONES.with(|count| count.set(count.get() + 1));
            Self
        }
    }

    impl PartialEq for ModelCloneTracker {
        fn eq(&self, _: &Self) -> bool {
            true
        }
    }

    pub(crate) fn reset_model_clone_count() {
        MODEL_CLONES.with(|count| count.set(0));
    }

    pub(crate) fn model_clone_count() -> usize {
        MODEL_CLONES.with(Cell::get)
    }

    pub(super) fn record_cache_parse(config_dir: &Path) {
        *CACHE_PARSES
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .entry(config_dir.to_path_buf())
            .or_default() += 1;
    }

    pub(crate) fn cache_parse_count(config_dir: &Path) -> usize {
        CACHE_PARSES
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(config_dir)
            .copied()
            .unwrap_or(0)
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub(crate) struct Limits {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) context: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) output: Option<u64>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub(crate) struct Modalities {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) input: Option<Vec<String>>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub(crate) struct Cost {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) input: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) output: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) cache_read: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) cache_write: Option<f64>,
}

/// 远端字段仅按白名单反序列化；effort 只由手写元数据提供。
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub(crate) struct Model {
    pub(crate) id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) name: Option<String>,
    #[serde(
        default,
        deserialize_with = "optional_object",
        skip_serializing_if = "Option::is_none"
    )]
    pub(crate) limit: Option<Limits>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) reasoning: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) reasoning_options: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) tool_call: Option<bool>,
    #[serde(
        default,
        deserialize_with = "optional_object",
        skip_serializing_if = "Option::is_none"
    )]
    pub(crate) modalities: Option<Modalities>,
    #[serde(
        default,
        deserialize_with = "optional_object",
        skip_serializing_if = "Option::is_none"
    )]
    pub(crate) cost: Option<Cost>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) status: Option<String>,
    #[serde(skip)]
    pub(crate) effort: Option<Vec<Effort>>,
    #[cfg(test)]
    #[serde(skip)]
    clone_tracker: test_hooks::ModelCloneTracker,
}

impl Model {
    pub(crate) fn input_modalities(&self) -> Option<Vec<InputModality>> {
        let raw = self.modalities.as_ref()?.input.as_ref()?;
        let mut modalities = Vec::new();
        for item in raw {
            if let Ok(modality) = item.parse::<InputModality>()
                && !modalities.contains(&modality)
            {
                modalities.push(modality);
            }
        }
        Some(modalities)
    }

    fn overlay(&mut self, handwritten: &ModelMetadata) {
        if let Some(context) = handwritten.context {
            self.limit.get_or_insert_default().context = Some(context);
        }
        if let Some(output) = handwritten.output {
            self.limit.get_or_insert_default().output = Some(output);
        }
        if let Some(input) = &handwritten.input {
            self.modalities.get_or_insert_default().input = Some(
                input
                    .iter()
                    .map(|modality| modality.as_str().to_owned())
                    .collect(),
            );
        }
        self.reasoning = handwritten.reasoning.or(self.reasoning);
        self.effort.clone_from(&handwritten.effort);
        if let Some(tools) = handwritten.tools {
            self.tool_call = Some(tools);
        }
        if let Some(cost) = &handwritten.cost {
            let merged = self.cost.get_or_insert_default();
            merged.input = cost.input.or(merged.input);
            merged.output = cost.output.or(merged.output);
            merged.cache_read = cost.cache_read.or(merged.cache_read);
            merged.cache_write = cost.cache_write.or(merged.cache_write);
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct CatalogEntry {
    #[serde(deserialize_with = "objects_by_id")]
    models: BTreeMap<String, Model>,
}

/// 命名记录只接受对象，避免 Serde 将位置数组解释为结构体字段。
struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ObjectVisitor<T>(std::marker::PhantomData<T>);

        impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for ObjectVisitor<T> {
            type Value = Object<T>;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a JSON object")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                map: A,
            ) -> Result<Self::Value, A::Error> {
                T::deserialize(serde::de::value::MapAccessDeserializer::new(map)).map(Object)
            }
        }

        deserializer.deserialize_map(ObjectVisitor(std::marker::PhantomData))
    }
}

fn optional_object<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    Option::<Object<T>>::deserialize(deserializer).map(|value| value.map(|object| object.0))
}

fn objects_by_id<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, T>, D::Error> {
    BTreeMap::<String, Object<T>>::deserialize(deserializer).map(|objects| {
        objects
            .into_iter()
            .map(|(id, object)| (id, object.0))
            .collect()
    })
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
struct Catalog(#[serde(deserialize_with = "objects_by_id")] BTreeMap<String, CatalogEntry>);

impl Catalog {
    fn parse(source: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(source)
    }

    fn filtered(source: &[u8], registry: &ProviderRegistry) -> Result<Self, serde_json::Error> {
        let mut raw: BTreeMap<String, serde_json::Value> = serde_json::from_slice(source)?;
        let mut entries = BTreeMap::new();
        let builtins = ProviderRegistry::builtins();
        for provider in builtins.iter().chain(registry.iter()) {
            if let Some(id) = &provider.catalog
                && let Some(mut value) = raw.remove(id)
            {
                // `google-vertex` 原始目录混有第三方托管模型（Anthropic/MaaS 等），
                // 它们自带不同的 `provider.npm`，不能走 Google 官方 publisher 端点。
                if id == "google-vertex"
                    && let Some(models) = value
                        .get_mut("models")
                        .and_then(serde_json::Value::as_object_mut)
                {
                    models.retain(|_, model| {
                        model
                            .get("provider")
                            .and_then(|provider| provider.get("npm"))
                            .and_then(serde_json::Value::as_str)
                            .is_none_or(|npm| npm == "@ai-sdk/google-vertex")
                    });
                }
                let Object(entry) = serde_json::from_value(value)?;
                entries.insert(id.clone(), entry);
            }
        }
        Ok(Self(entries))
    }

    fn to_json(&self) -> Result<Vec<u8>, serde_json::Error> {
        let mut value = serde_json::to_value(self)?;
        value.sort_all_objects();
        let mut bytes = serde_json::to_vec_pretty(&value)?;
        bytes.push(b'\n');
        Ok(bytes)
    }
}

/// 将 models.dev 原始 JSON 过滤为可审查的快照；对象键排序，末尾保留换行。
pub(crate) fn snapshot_from_json(source: &[u8]) -> Result<Vec<u8>, MetadataError> {
    let catalog = Catalog::filtered(source, &ProviderRegistry::builtins())?;
    Ok(catalog.to_json()?)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: SystemTime,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(unix)]
    ctime: i64,
    #[cfg(unix)]
    ctime_nsec: i64,
}

impl FileStamp {
    fn from_metadata(metadata: &std::fs::Metadata) -> Option<Self> {
        let modified = metadata.modified().ok()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Some(Self {
                len: metadata.len(),
                modified,
                dev: metadata.dev(),
                ino: metadata.ino(),
                ctime: metadata.ctime(),
                ctime_nsec: metadata.ctime_nsec(),
            })
        }
        #[cfg(not(unix))]
        {
            Some(Self {
                len: metadata.len(),
                modified,
            })
        }
    }

    fn is_racy(self, now: SystemTime) -> bool {
        match now.duration_since(self.modified) {
            Ok(age) => age < RACY_MTIME_WINDOW,
            // 未来时间戳或时钟回拨一律视为不稳定，强制从磁盘重读。
            Err(_) => true,
        }
    }
}

struct CachedCatalog {
    stamp: FileStamp,
    catalog: Arc<Catalog>,
}

static CATALOG_CACHE: LazyLock<RwLock<HashMap<PathBuf, CachedCatalog>>> =
    LazyLock::new(RwLock::default);

/// 发布新的 `cache/models.json` 后主动使该配置目录的缓存条目失效。
pub(super) fn invalidate_catalog_cache(config_dir: &Path) {
    evict_catalog_cache(config_dir);
}

fn evict_catalog_cache(config_dir: &Path) {
    let present = CATALOG_CACHE
        .read()
        .unwrap_or_else(|error| error.into_inner())
        .contains_key(config_dir);
    if present {
        CATALOG_CACHE
            .write()
            .unwrap_or_else(|error| error.into_inner())
            .remove(config_dir);
    }
}

fn load_merged_catalog_from_disk(config_dir: &Path, path: &Path) -> Arc<Catalog> {
    let Ok(bytes) = std::fs::read(path) else {
        return Arc::clone(&BUILTIN_SNAPSHOT);
    };
    #[cfg(test)]
    test_hooks::record_cache_parse(config_dir);
    #[cfg(not(test))]
    let _ = config_dir;
    let Ok(mut catalog) = Catalog::parse(&bytes) else {
        return Arc::clone(&BUILTIN_SNAPSHOT);
    };
    for (id, entry) in &BUILTIN_SNAPSHOT.0 {
        catalog.0.entry(id.clone()).or_insert_with(|| entry.clone());
    }
    Arc::new(catalog)
}

pub(crate) struct Metadata {
    catalog: Arc<Catalog>,
}

impl Metadata {
    pub(crate) fn has_catalog(&self, id: &str) -> bool {
        self.catalog.0.contains_key(id)
    }

    /// 缓存保留全部 catalog；缺失的内置条目回落快照，不补回缓存删除的模型或字段。
    pub(crate) fn load(config_dir: &Path) -> Self {
        let path = config_dir.join("cache/models.json");
        let Ok(meta_before) = std::fs::metadata(&path) else {
            evict_catalog_cache(config_dir);
            return Self {
                catalog: Arc::clone(&BUILTIN_SNAPSHOT),
            };
        };
        if !meta_before.is_file() {
            evict_catalog_cache(config_dir);
            return Self {
                catalog: Arc::clone(&BUILTIN_SNAPSHOT),
            };
        }
        let Some(stamp_before) = FileStamp::from_metadata(&meta_before) else {
            evict_catalog_cache(config_dir);
            return Self {
                catalog: load_merged_catalog_from_disk(config_dir, &path),
            };
        };
        let now = SystemTime::now();
        let racy = stamp_before.is_racy(now);
        if !racy {
            let cache = CATALOG_CACHE
                .read()
                .unwrap_or_else(|error| error.into_inner());
            if let Some(entry) = cache.get(config_dir)
                && entry.stamp == stamp_before
            {
                return Self {
                    catalog: Arc::clone(&entry.catalog),
                };
            }
        }
        // 磁盘读取与 JSON 解析在锁外完成，避免并发轮次在 I/O 上相互阻塞。
        let catalog = load_merged_catalog_from_disk(config_dir, &path);
        let stable_after = !racy
            && std::fs::metadata(&path)
                .ok()
                .filter(std::fs::Metadata::is_file)
                .and_then(|meta| FileStamp::from_metadata(&meta))
                == Some(stamp_before)
            && !stamp_before.is_racy(SystemTime::now());
        if stable_after {
            CATALOG_CACHE
                .write()
                .unwrap_or_else(|error| error.into_inner())
                .insert(
                    config_dir.to_path_buf(),
                    CachedCatalog {
                        stamp: stamp_before,
                        catalog: Arc::clone(&catalog),
                    },
                );
        } else {
            evict_catalog_cache(config_dir);
        }
        Self { catalog }
    }

    /// 仅解析单个模型：查找对应 catalog 与 `provider.models` 条目并应用默认 `tool_call`。
    pub(crate) fn model(&self, provider: &Provider, model_id: &str) -> Option<Model> {
        let catalog_model = provider
            .catalog
            .as_ref()
            .and_then(|id| self.catalog.0.get(id))
            .and_then(|entry| entry.models.get(model_id));
        let handwritten = provider.models.get(model_id);
        let mut model = match (catalog_model, handwritten) {
            (Some(entry), Some(handwritten)) => {
                let mut model = entry.clone();
                model.overlay(handwritten);
                model
            }
            (Some(entry), None) => entry.clone(),
            (None, Some(handwritten)) => {
                let mut model = Model {
                    id: model_id.to_owned(),
                    ..Model::default()
                };
                model.overlay(handwritten);
                model
            }
            (None, None) => return None,
        };
        model.tool_call.get_or_insert(true);
        Some(model)
    }

    pub(crate) fn merge(&self, provider: &Provider) -> BTreeMap<String, Model> {
        let mut models = provider
            .catalog
            .as_ref()
            .and_then(|id| self.catalog.0.get(id))
            .map(|entry| entry.models.clone())
            .unwrap_or_default();
        for (id, handwritten) in &provider.models {
            models
                .entry(id.as_str().to_owned())
                .or_insert_with(|| Model {
                    id: id.as_str().to_owned(),
                    ..Model::default()
                })
                .overlay(handwritten);
        }
        for model in models.values_mut() {
            model.tool_call.get_or_insert(true);
        }
        models
    }
}

#[cfg(test)]
mod tests;
