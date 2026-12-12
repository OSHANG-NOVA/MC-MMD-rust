//! 诊断出口：打印 unitypackage 的解析中间结果

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use super::package::UnityPackage;
use crate::Result;

/// 输出包内结构与 FBX 解析概要
pub fn describe<P: AsRef<Path>>(path: P) -> Result<String> {
    let path = path.as_ref();
    let package = UnityPackage::open(path)?;
    let mut out = String::new();

    let _ = writeln!(out, "=== 包内资产 {} 项 ===", package.assets.len());
    let mut by_ext: HashMap<String, usize> = HashMap::new();
    for asset in &package.assets {
        *by_ext.entry(asset.extension()).or_insert(0) += 1;
    }
    let mut exts: Vec<_> = by_ext.into_iter().collect();
    exts.sort();
    for (ext, count) in exts {
        let _ = writeln!(out, "  .{}: {}", ext, count);
    }

    // 材质
    let _ = writeln!(out, "\n=== Unity 材质 ===");
    for asset in package.by_extension("mat") {
        if let Some(text) = asset.text() {
            let m = super::package::parse_material(&text);
            let _ = writeln!(
                out,
                "  {} name='{}' tex={:?} color={:?}",
                asset.pathname, m.name, m.main_texture_guid, m.color
            );
        }
    }

    // 预制体
    let _ = writeln!(out, "\n=== 预制体渲染器 ===");
    for asset in package.by_extension("prefab") {
        if let Some(text) = asset.text() {
            let renderers = super::package::parse_prefab(&text);
            let _ = writeln!(out, "  {}: {} 个渲染器", asset.pathname, renderers.len());
            for r in &renderers {
                let _ = writeln!(
                    out,
                    "    GameObject '{}' 材质 {} 个: {:?}",
                    r.game_object,
                    r.material_guids.len(),
                    r.material_guids
                );
            }
        }
    }

    // 贴图资产
    let _ = writeln!(out, "\n=== 图片资产 ===");
    for asset in package.assets.iter() {
        let ext = asset.extension();
        if matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "tga" | "psd") {
            let _ = writeln!(
                out,
                "  guid={} path={} size={}",
                asset.guid,
                asset.pathname,
                asset.data.as_ref().map(|d| d.len()).unwrap_or(0)
            );
        }
    }

    // FBX
    let _ = writeln!(out, "\n=== FBX ===");
    let dir = path.parent().unwrap_or(Path::new(".")).join(".unitypackage_probe");
    fs::create_dir_all(&dir)?;
    for asset in package.by_extension("fbx") {
        let bytes = match &asset.data {
            Some(b) => b,
            None => continue,
        };
        let temp = dir.join(format!("{}.fbx", asset.guid));
        fs::write(&temp, bytes)?;
        match super::fbx_model::extract(&temp) {
            Ok(data) => {
                let _ = writeln!(
                    out,
                    "  {}: 骨骼 {} 网格 {}",
                    asset.pathname,
                    data.bones.len(),
                    data.meshes.len()
                );
                for b in &data.bones {
                    let _ = writeln!(
                        out,
                        "      bone '{}' parent={} pos=({:.2},{:.2},{:.2})",
                        b.name,
                        b.parent,
                        b.world.w_axis.x,
                        b.world.w_axis.y,
                        b.world.w_axis.z
                    );
                }
                for m in &data.meshes {
                    let _ = writeln!(
                        out,
                        "      mesh '{}' verts={} tris={} slots={:?}",
                        m.model_name,
                        m.positions.len(),
                        m.indices.len() / 3,
                        m.material_slots
                    );
                }
            }
            Err(e) => {
                let _ = writeln!(out, "  {}: 解析失败 {}", asset.pathname, e);
            }
        }
    }

    Ok(out)
}
