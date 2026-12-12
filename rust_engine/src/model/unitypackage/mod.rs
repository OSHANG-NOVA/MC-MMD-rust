//! unitypackage 模型加载总装
//!
//! 流程：解包 → 读预制体与材质 → 按 GUID 取贴图 → 读 FBX 取网格与骨骼 → 组装为 `MmdModel`

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use glam::{Mat4, Vec2, Vec3, Vec4};

mod bone_names;
mod fbx_model;
mod package;

#[doc(hidden)]
pub mod probe;

use package::UnityPackage;
use crate::model::runtime::MmdModel;
use crate::model::{MmdMaterial, RuntimeVertex, SubMesh, VertexWeight};
use crate::skeleton::{BoneFlags, BoneLink, BoneSet};
use crate::{MmdError, Result};

/// FBX 世界坐标 → PMX 单位的换算。
///
/// Unity 网格的模型矩阵通常含 ×100（米 → 厘米），故世界坐标已是厘米。
/// PMX 中人物身高约 13~20 单位而实高约 1.1~1.6 米，即 1 米 ≈ 12.5 单位，
/// 故厘米转 PMX 的系数为 12.5 / 100 = 0.125。
const UNITY_TO_PMX_SCALE: f32 = 0.125;

/// 从 unitypackage 加载模型
pub fn load_unitypackage<P: AsRef<Path>>(path: P) -> Result<MmdModel> {
    let path = path.as_ref();
    let package = UnityPackage::open(path)?;

    let model_name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unitypackage_model")
        .to_string();

    // 贴图落盘目录：与包同级的隐藏目录
    let texture_dir = prepare_texture_dir(path)?;

    // 1. 材质：GUID → UnityMaterial
    let mut unity_materials: HashMap<String, package::UnityMaterial> = HashMap::new();
    for asset in package.by_extension("mat") {
        if let Some(text) = asset.text() {
            unity_materials.insert(asset.guid.clone(), package::parse_material(&text));
        }
    }

    // 2. 预制体：GameObject 名 → 材质 GUID 列表
    let mut renderer_materials: HashMap<String, Vec<String>> = HashMap::new();
    for asset in package.by_extension("prefab") {
        if let Some(text) = asset.text() {
            for renderer in package::parse_prefab(&text) {
                if renderer.game_object.is_empty() {
                    continue;
                }
                renderer_materials
                    .entry(renderer.game_object)
                    .or_insert(renderer.material_guids);
            }
        }
    }

    // 3. FBX：取面数最多者为主模型
    let fbx_assets = package.by_extension("fbx");
    if fbx_assets.is_empty() {
        return Err(MmdError::UnityPackage("包内没有 FBX 模型".into()));
    }

    let mut best: Option<(fbx_model::FbxModelData, usize)> = None;
    for asset in &fbx_assets {
        let bytes = match &asset.data {
            Some(b) => b,
            None => continue,
        };
        let temp = write_temp_fbx(&texture_dir, &asset.guid, bytes)?;
        let extracted = match fbx_model::extract(&temp) {
            Ok(d) => d,
            Err(e) => {
                log::warn!("FBX 解析失败（{}）: {}", asset.pathname, e);
                let _ = fs::remove_file(&temp);
                continue;
            }
        };
        let _ = fs::remove_file(&temp);

        let weight = extracted
            .meshes
            .iter()
            .map(|m| m.positions.len())
            .sum::<usize>();
        let better = best.as_ref().map(|(_, w)| weight > *w).unwrap_or(true);
        if better {
            best = Some((extracted, weight));
        }
    }

    let (fbx, _) = best.ok_or_else(|| MmdError::UnityPackage("包内 FBX 均无法解析".into()))?;

    if fbx.meshes.is_empty() {
        return Err(MmdError::UnityPackage("FBX 内没有可用网格".into()));
    }

    // 4. 组装
    let mut model = MmdModel::new();
    model.name = model_name;

    let (bone_set, bone_world) = build_skeleton(&fbx.bones);
    model.bone_manager = bone_set;

    // 材质表：FBX 材质名 → 引擎材质下标
    let mut material_lookup: HashMap<String, i32> = HashMap::new();
    let mut materials: Vec<MmdMaterial> = Vec::new();
    let mut texture_paths: Vec<String> = Vec::new();
    let mut texture_of_material: HashMap<i32, i32> = HashMap::new();

    // 骨骼全局矩阵（用于把顶点与蒙皮搬到 MMD 空间）
    let to_mmd = Mat4::from_scale(Vec3::splat(UNITY_TO_PMX_SCALE)) * flip_z();

    let mut vertices: Vec<RuntimeVertex> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();
    let mut weights: Vec<VertexWeight> = Vec::new();
    let mut submeshes: Vec<SubMesh> = Vec::new();

    // 若 FBX 无骨骼，整体挂到根骨
    let fallback_bone = if bone_world.is_empty() { -1 } else { 0 };

    for mesh in &fbx.meshes {
        let base_vertex = vertices.len() as u32;

        for i in 0..mesh.positions.len() {
            let p = to_mmd.transform_point3(mesh.positions[i]);
            let n = to_mmd.transform_vector3(mesh.normals[i]).normalize_or_zero();
            // FBX 与引擎 UV 原点均在左下，但 Z 翻转后需保持 V 不变
            let uv: Vec2 = mesh.uvs[i];
            vertices.push(RuntimeVertex {
                position: p,
                normal: n,
                uv: Vec2::new(uv.x, 1.0 - uv.y),
            });

            weights.push(to_vertex_weight(&mesh.skin[i], fallback_bone));
        }

        // 按材质槽切分子网格
        let mut groups: Vec<(u32, Vec<u32>)> = Vec::new();
        for (tri_index, chunk) in mesh.indices.chunks_exact(3).enumerate() {
            let slot = mesh
                .triangle_material
                .get(tri_index)
                .copied()
                .unwrap_or(0);
            let entry = match groups.iter_mut().find(|(s, _)| *s == slot) {
                Some(e) => e,
                None => {
                    groups.push((slot, Vec::new()));
                    groups.last_mut().unwrap()
                }
            };
            entry.1.push(chunk[0] + base_vertex);
            entry.1.push(chunk[1] + base_vertex);
            entry.1.push(chunk[2] + base_vertex);
        }

        for (slot, tris) in groups {
            if tris.is_empty() {
                continue;
            }
            let fbx_material_name = mesh
                .material_slots
                .get(slot as usize)
                .cloned()
                .unwrap_or_default();

            let material_key = format!("{}#{}", mesh.model_name, slot);
            let material_id = match material_lookup.get(&material_key) {
                Some(&id) => id,
                None => {
                    let id = materials.len() as i32;
                    let (material, texture_path) = build_material(
                        &fbx_material_name,
                        &mesh.model_name,
                        slot as usize,
                        &renderer_materials,
                        &unity_materials,
                        &package,
                        &texture_dir,
                        &mut texture_paths,
                    );
                    if let Some(tex_path) = texture_path {
                        let tex_index = texture_paths.len() as i32;
                        texture_paths.push(tex_path);
                        texture_of_material.insert(id, tex_index);
                    }
                    materials.push(material);
                    material_lookup.insert(material_key, id);
                    id
                }
            };

            let begin = indices.len() as u32;
            let count = tris.len() as u32;
            indices.extend_from_slice(&tris);
            submeshes.push(SubMesh::new(begin, count, material_id));
        }
    }

    // 贴图下标回填
    for (material_id, texture_index) in texture_of_material {
        if let Some(m) = materials.get_mut(material_id as usize) {
            m.texture_index = texture_index;
        }
    }

    if vertices.is_empty() || indices.is_empty() {
        return Err(MmdError::UnityPackage("网格为空".into()));
    }

    let update_positions: Vec<Vec3> = vertices.iter().map(|v| v.position).collect();
    let update_normals: Vec<Vec3> = vertices.iter().map(|v| v.normal).collect();
    let update_uvs: Vec<Vec2> = vertices.iter().map(|v| v.uv).collect();

    model.vertices = vertices;
    model.indices = indices;
    model.weights = weights;
    model.materials = materials;
    model.submeshes = submeshes;
    model.texture_paths = texture_paths;
    model.rigid_bodies = Vec::new();
    model.joints = Vec::new();
    model.update_positions = update_positions;
    model.update_normals = update_normals;
    model.update_uvs = update_uvs;

    model
        .morph_manager
        .set_material_count(model.materials.len());
    model.morph_manager.set_vertex_count(model.vertices.len());
    model.init_material_visibility();
    model.initialize_animation();
    model.tick_animation(0.0);

    log::info!(
        "unitypackage 加载完成: {} (顶点:{}, 面:{}, 材质:{}, 骨骼:{}, 贴图:{})",
        model.name,
        model.vertex_count(),
        model.index_count() / 3,
        model.material_count(),
        model.bone_manager.bone_count(),
        model.texture_paths.len(),
    );

    Ok(model)
}

/// Z 轴翻转：FBX 为右手系、Z 朝前，MMD 为左手系
fn flip_z() -> Mat4 {
    Mat4::from_scale(Vec3::new(1.0, 1.0, -1.0))
}

fn to_vertex_weight(list: &[(usize, f32)], fallback: i32) -> VertexWeight {
    if list.is_empty() {
        return VertexWeight::Bdef1 { bone: fallback.max(0) };
    }
    if list.len() == 1 {
        return VertexWeight::Bdef1 {
            bone: list[0].0 as i32,
        };
    }
    let mut bones = [fallback.max(0); 4];
    let mut ws = [0.0f32; 4];
    for (i, (bone, w)) in list.iter().take(4).enumerate() {
        bones[i] = *bone as i32;
        ws[i] = *w;
    }
    VertexWeight::Bdef4 {
        bones,
        weights: ws,
    }
}

/// 由 FBX 骨骼构建引擎骨骼集合
///
/// 顶点在写入时已按绑定姿势烘焙到世界空间，故绑定姿势下蒙皮矩阵必须为单位阵。
/// `BoneSet::build_hierarchy` 正是以「仅平移」构造初始世界矩阵，
/// 其 `inverse_init = inverse(T(pos))` 恰好抵消，无需另设逆绑定矩阵。
fn build_skeleton(bones: &[fbx_model::FbxBone]) -> (BoneSet, Vec<Mat4>) {
    let mut set = BoneSet::new();
    let to_mmd = Mat4::from_scale(Vec3::splat(UNITY_TO_PMX_SCALE)) * flip_z();

    let mut world_matrices = Vec::with_capacity(bones.len());
    let mut levels = vec![0i32; bones.len()];

    for (i, bone) in bones.iter().enumerate() {
        let world = to_mmd * bone.world;
        let position = world.col(3).truncate();

        // 变换层级 = 父层级 + 1，保证父骨骼先于子骨骼更新
        levels[i] = if bone.parent >= 0 && (bone.parent as usize) < i {
            levels[bone.parent as usize] + 1
        } else {
            0
        };

        let mut link = BoneLink::new(
            bone_names::unity_to_mmd_bone_name(&bone.name)
                .map(|s| s.to_string())
                .unwrap_or_else(|| bone.name.clone()),
        );
        link.parent_index = bone.parent;
        link.initial_position = position;
        link.flags = BoneFlags::ROTATABLE | BoneFlags::MOVABLE;
        link.transform_level = levels[i];
        set.add_bone(link);
        world_matrices.push(world);
    }

    set.build_hierarchy();
    set.update_skinning_matrices();

    (set, world_matrices)
}

/// 组装单个引擎材质
#[allow(clippy::too_many_arguments)]
fn build_material(
    fbx_material_name: &str,
    model_name: &str,
    slot_index: usize,
    renderer_materials: &HashMap<String, Vec<String>>,
    unity_materials: &HashMap<String, package::UnityMaterial>,
    package: &UnityPackage,
    texture_dir: &Path,
    texture_paths: &mut Vec<String>,
) -> (MmdMaterial, Option<String>) {
    let mut material = MmdMaterial {
        name: fbx_material_name.to_string(),
        diffuse: Vec4::new(1.0, 1.0, 1.0, 1.0),
        specular: Vec3::ZERO,
        specular_strength: 0.0,
        ambient: Vec3::new(0.5, 0.5, 0.5),
        edge_color: Vec4::new(0.0, 0.0, 0.0, 1.0),
        edge_scale: 0.0,
        texture_index: -1,
        environment_index: -1,
        toon_index: -1,
        // 双面渲染，避免 FBX 朝向差异造成破面
        draw_flags: 0x01,
    };

    // 按预制体里该 GameObject 的材质顺序取用
    let guids = match renderer_materials.get(model_name) {
        Some(g) if !g.is_empty() => g,
        _ => return (material, None),
    };

    // Unity 预制体的材质列表与子网格一一对应，故按槽位顺序取；
    // 若槽位越界，则退回按名称宽松匹配。
    let positional = guids
        .get(slot_index)
        .and_then(|guid| unity_materials.get(guid));
    let chosen = positional
        .or_else(|| {
            guids
                .iter()
                .filter_map(|guid| unity_materials.get(guid))
                .find(|m| names_match(&m.name, fbx_material_name))
        })
        .or_else(|| {
            guids
                .iter()
                .filter_map(|guid| unity_materials.get(guid))
                .next()
        });

    let unity_material = match chosen {
        Some(m) => m,
        None => return (material, None),
    };

    material.diffuse = Vec4::from_array(unity_material.color);
    material.ambient = Vec3::new(
        unity_material.color[0] * 0.5,
        unity_material.color[1] * 0.5,
        unity_material.color[2] * 0.5,
    );

    // 贴图：按 GUID 取包内图片并落盘
    let texture_path = unity_material
        .main_texture_guid
        .as_deref()
        .and_then(|guid| package.find_guid(guid))
        .and_then(|asset| {
            let bytes = asset.data.as_ref()?;
            let ext = asset.extension();
            let file_name = format!("{}.{}", asset.guid, if ext.is_empty() { "png" } else { &ext });
            let target = texture_dir.join(&file_name);
            if !target.exists() {
                fs::write(&target, bytes).ok()?;
            }
            Some(target.to_string_lossy().replace('\\', "/"))
        });

    let _ = texture_paths;
    (material, texture_path)
}

/// 宽松比对 FBX 材质名与 Unity 材质名
fn names_match(unity_name: &str, fbx_name: &str) -> bool {
    let a = unity_name.trim().to_ascii_lowercase();
    let b = fbx_name.trim().to_ascii_lowercase();
    if a == b {
        return true;
    }
    let a_head = a.split('.').next().unwrap_or(&a);
    let b_head = b.split('.').next().unwrap_or(&b);
    a_head == b_head
}

/// 准备贴图输出目录
fn prepare_texture_dir(package_path: &Path) -> Result<PathBuf> {
    let parent = package_path
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));
    let dir = parent.join(".unitypackage_textures");
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// FBX 需要以文件形式交给解析器，故先落临时文件
fn write_temp_fbx(dir: &Path, guid: &str, bytes: &[u8]) -> Result<PathBuf> {
    let target = dir.join(format!(".{}.fbx", guid));
    fs::write(&target, bytes)?;
    Ok(target)
}
