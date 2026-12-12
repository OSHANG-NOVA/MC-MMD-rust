//! `.unitypackage` 解包与 Unity YAML 资产解析
//!
//! unitypackage 是 gzip 压缩的 tar：每个资产占一个以 GUID 命名的目录，
//! 内含 `pathname`（工程内真实路径）、`asset`（资产本体）、`asset.meta`。

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

use flate2::read::GzDecoder;

use crate::{MmdError, Result};

/// 包内单个资产
pub struct PkgAsset {
    /// 资产 GUID（目录名）
    pub guid: String,
    /// 工程内路径，例如 `Assets/xxx/Materials/Body.mat`
    pub pathname: String,
    /// 资产本体字节
    pub data: Option<Vec<u8>>,
}

impl PkgAsset {
    /// 资产文件名（不含目录）
    pub fn file_name(&self) -> &str {
        self.pathname
            .rsplit('/')
            .next()
            .unwrap_or(self.pathname.as_str())
    }

    /// 资产扩展名（小写，不含点）
    pub fn extension(&self) -> String {
        self.file_name()
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .unwrap_or_default()
    }

    /// 资产本体文本（UTF-8 有损解码）
    pub fn text(&self) -> Option<String> {
        self.data
            .as_ref()
            .map(|d| String::from_utf8_lossy(d).into_owned())
    }
}

/// 已解包的 unitypackage
pub struct UnityPackage {
    pub assets: Vec<PkgAsset>,
}

impl UnityPackage {
    /// 打开并解析 unitypackage
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self> {
        let file = File::open(path.as_ref())?;
        let mut decoder = GzDecoder::new(BufReader::new(file));
        let mut raw = Vec::new();
        decoder
            .read_to_end(&mut raw)
            .map_err(|e| MmdError::UnityPackage(format!("解压 unitypackage 失败: {}", e)))?;

        let entries = read_tar(&raw)?;

        // 按 GUID 目录归并
        let mut grouped: HashMap<String, HashMap<String, Vec<u8>>> = HashMap::new();
        for (name, data) in entries {
            let mut parts = name.splitn(2, '/');
            let guid = match parts.next() {
                Some(g) if !g.is_empty() => g.to_string(),
                _ => continue,
            };
            let rest = match parts.next() {
                Some(r) if !r.is_empty() => r.to_string(),
                _ => continue,
            };
            grouped.entry(guid).or_default().insert(rest, data);
        }

        let mut assets = Vec::with_capacity(grouped.len());
        for (guid, mut files) in grouped {
            let pathname = match files.remove("pathname") {
                Some(bytes) => String::from_utf8_lossy(&bytes).trim().to_string(),
                None => continue,
            };
            if pathname.is_empty() {
                continue;
            }
            assets.push(PkgAsset {
                guid,
                pathname,
                data: files.remove("asset"),
            });
        }

        if assets.is_empty() {
            return Err(MmdError::UnityPackage("包内没有任何资产".into()));
        }

        Ok(Self { assets })
    }

    /// 按扩展名筛选资产
    pub fn by_extension(&self, ext: &str) -> Vec<&PkgAsset> {
        self.assets
            .iter()
            .filter(|a| a.extension() == ext)
            .collect()
    }

    /// 按 GUID 查找
    pub fn find_guid(&self, guid: &str) -> Option<&PkgAsset> {
        self.assets.iter().find(|a| a.guid == guid)
    }
}

/// 解析 tar，返回 (完整路径, 内容)
fn read_tar(data: &[u8]) -> Result<Vec<(String, Vec<u8>)>> {
    const BLOCK: usize = 512;
    let mut out = Vec::new();
    let mut pos = 0usize;

    while pos + BLOCK <= data.len() {
        let header = &data[pos..pos + BLOCK];
        // 全零块表示归档结束
        if header.iter().all(|&b| b == 0) {
            break;
        }

        let name = tar_str(&header[0..100]);
        let prefix = tar_str(&header[345..500]);
        let size = tar_octal(&header[124..136]);
        let typeflag = header[156];

        let full = if prefix.is_empty() {
            name
        } else {
            format!("{}/{}", prefix, name)
        };

        pos += BLOCK;
        if pos + size > data.len() {
            break;
        }

        // '0' 与 '\0' 均为普通文件；其余（目录、链接）跳过内容
        if typeflag == b'0' || typeflag == 0 {
            out.push((full, data[pos..pos + size].to_vec()));
        }

        pos += size.div_ceil(BLOCK) * BLOCK;
    }

    Ok(out)
}

fn tar_str(raw: &[u8]) -> String {
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    String::from_utf8_lossy(&raw[..end]).trim().to_string()
}

fn tar_octal(raw: &[u8]) -> usize {
    let text = tar_str(raw);
    if text.is_empty() {
        return 0;
    }
    usize::from_str_radix(text.trim_start_matches('0'), 8).unwrap_or(0)
}

// ============================================================================
// Unity YAML 资产
// ============================================================================

/// Unity 材质（`.mat`）
#[derive(Clone, Debug, Default)]
pub struct UnityMaterial {
    pub name: String,
    /// 主贴图 GUID
    pub main_texture_guid: Option<String>,
    /// 主色
    pub color: [f32; 4],
    /// 透明度裁剪阈值
    pub cutoff: f32,
    /// 是否启用 Alpha 混合
    pub alpha_blend: bool,
}

/// 预制体中的渲染器
#[derive(Clone, Debug, Default)]
pub struct PrefabRenderer {
    /// 挂载该渲染器的 GameObject 名
    pub game_object: String,
    /// 材质 GUID 列表（顺序即子网格顺序）
    pub material_guids: Vec<String>,
}

/// 主贴图属性优先级（不同着色器命名不同）
const MAIN_TEXTURE_KEYS: &[&str] = &[
    "_MainTex",
    "_BaseMap",
    "_BaseColorMap",
    "_BaseColorTexture",
    "_AlbedoTexture",
    "_BaseTexture",
];

/// 解析 Unity 材质 YAML
pub fn parse_material(text: &str) -> UnityMaterial {
    let mut material = UnityMaterial {
        color: [1.0, 1.0, 1.0, 1.0],
        cutoff: 0.5,
        ..Default::default()
    };

    // 贴图槽：键名 → GUID
    let mut texture_slots: HashMap<String, String> = HashMap::new();
    let mut current_slot: Option<String> = None;

    for line in text.lines() {
        let trimmed = line.trim();

        if let Some(rest) = trimmed.strip_prefix("- _") {
            if let Some(key) = rest.strip_suffix(':') {
                current_slot = Some(format!("_{}", key));
            }
            continue;
        }

        if let Some(slot) = current_slot.clone() {
            if trimmed.starts_with("m_Texture:") {
                if let Some(guid) = extract_guid(trimmed) {
                    texture_slots.insert(slot, guid);
                }
                current_slot = None;
                continue;
            }
            // 仅允许 m_Scale / m_Offset 属于当前槽位
            if !trimmed.starts_with("m_Scale:") && !trimmed.starts_with("m_Offset:") {
                current_slot = None;
            }
        }

        if let Some(rest) = trimmed.strip_prefix("m_Name:") {
            material.name = rest.trim().to_string();
        } else if trimmed.starts_with("_Color:") || trimmed.starts_with("_BaseColor:") {
            if let Some(rgba) = extract_rgba(trimmed) {
                material.color = rgba;
            }
        } else if let Some(rest) = trimmed.strip_prefix("_Cutoff:") {
            if let Ok(v) = rest.trim().parse::<f32>() {
                material.cutoff = v;
            }
        } else if let Some(rest) = trimmed.strip_prefix("_Mode:") {
            if let Ok(v) = rest.trim().parse::<i32>() {
                // Unity 标准：1=Cutout, 2=Fade, 3=Transparent
                material.alpha_blend = v >= 2;
            }
        }
    }

    for key in MAIN_TEXTURE_KEYS {
        if let Some(guid) = texture_slots.get(*key) {
            material.main_texture_guid = Some(guid.clone());
            break;
        }
    }
    if material.main_texture_guid.is_none() {
        material.main_texture_guid = texture_slots.values().next().cloned();
    }

    material
}

/// 从 `{fileID: 2800000, guid: xxx, type: 3}` 中取出 GUID
fn extract_guid(line: &str) -> Option<String> {
    let idx = line.find("guid:")?;
    let rest = line[idx + 5..].trim_start();
    let token: String = rest
        .chars()
        .take_while(|c| c.is_ascii_hexdigit())
        .collect();
    if token.len() == 32 {
        Some(token)
    } else {
        None
    }
}

/// 从 `{r: 1, g: 1, b: 1, a: 1}` 中取出颜色
fn extract_rgba(line: &str) -> Option<[f32; 4]> {
    let mut out = [1.0f32; 4];
    let mut found = false;
    for (channel, slot) in [('r', 0usize), ('g', 1), ('b', 2), ('a', 3)] {
        let pattern = format!("{}:", channel);
        if let Some(idx) = line.find(&pattern) {
            let rest = &line[idx + pattern.len()..];
            let token: String = rest
                .trim_start()
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-' || *c == 'e')
                .collect();
            if let Ok(v) = token.parse::<f32>() {
                out[slot] = v;
                found = true;
            }
        }
    }
    if found {
        Some(out)
    } else {
        None
    }
}

/// 解析预制体 YAML，提取所有渲染器及其材质
pub fn parse_prefab(text: &str) -> Vec<PrefabRenderer> {
    // Unity 多文档 YAML：`--- !u!<classID> &<fileID>`
    let mut game_object_names: HashMap<i64, String> = HashMap::new();
    let mut renderers: Vec<(i64, Vec<String>)> = Vec::new();

    let mut current_class: i64 = 0;
    let mut current_id: i64 = 0;
    let mut current_name = String::new();
    let mut current_materials: Vec<String> = Vec::new();
    let mut in_materials = false;

    let flush = |class_id: i64,
                 file_id: i64,
                 name: &mut String,
                 materials: &mut Vec<String>,
                 names: &mut HashMap<i64, String>,
                 renderers: &mut Vec<(i64, Vec<String>)>| {
        match class_id {
            1 => {
                if !name.is_empty() {
                    names.insert(file_id, std::mem::take(name));
                }
            }
            // MeshRenderer / SkinnedMeshRenderer / SpriteRenderer
            23 | 137 | 212 => {
                renderers.push((file_id, std::mem::take(materials)));
            }
            _ => {}
        }
        name.clear();
        materials.clear();
    };

    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("--- !u!") {
            flush(
                current_class,
                current_id,
                &mut current_name,
                &mut current_materials,
                &mut game_object_names,
                &mut renderers,
            );
            in_materials = false;

            let mut parts = rest.split_whitespace();
            current_class = parts
                .next()
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0);
            current_id = parts
                .next()
                .and_then(|s| s.trim_start_matches('&').parse::<i64>().ok())
                .unwrap_or(0);
            continue;
        }

        let trimmed = line.trim();

        if let Some(rest) = trimmed.strip_prefix("m_Name:") {
            current_name = rest.trim().to_string();
            continue;
        }

        if trimmed == "m_Materials:" {
            in_materials = true;
            continue;
        }

        if in_materials {
            if let Some(rest) = trimmed.strip_prefix("- {") {
                if let Some(guid) = extract_guid(rest) {
                    current_materials.push(guid);
                }
                continue;
            }
            if !trimmed.starts_with("- ") {
                in_materials = false;
            }
        }
    }

    flush(
        current_class,
        current_id,
        &mut current_name,
        &mut current_materials,
        &mut game_object_names,
        &mut renderers,
    );

    // 渲染器 → GameObject 名
    let mut result = Vec::with_capacity(renderers.len());
    let mut name_lookup: HashMap<i64, String> = game_object_names;

    // 第二遍：为渲染器找到所属 GameObject（需要读取 m_GameObject 行）
    let mut owner: HashMap<i64, i64> = HashMap::new();
    let mut current_id: i64 = 0;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("--- !u!") {
            current_id = rest
                .split_whitespace()
                .nth(1)
                .and_then(|s| s.trim_start_matches('&').parse::<i64>().ok())
                .unwrap_or(0);
            continue;
        }
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("m_GameObject:") {
            if let Some(start) = rest.find("fileID:") {
                let digits: String = rest[start + 7..]
                    .trim_start()
                    .chars()
                    .take_while(|c| c.is_ascii_digit() || *c == '-')
                    .collect();
                if let Ok(id) = digits.parse::<i64>() {
                    owner.insert(current_id, id);
                }
            }
        }
    }

    for (renderer_id, material_guids) in renderers {
        let game_object = owner
            .get(&renderer_id)
            .and_then(|go| name_lookup.remove(go))
            .unwrap_or_default();
        result.push(PrefabRenderer {
            game_object,
            material_guids,
        });
    }

    result
}
