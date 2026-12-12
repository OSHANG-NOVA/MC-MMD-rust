//! FBX 静态网格 + 骨骼 + 蒙皮提取（unitypackage 模型专用）
//!
//! 与 `animation/fbx_loader.rs` 分工不同：那边只取动画曲线，这里取几何、骨骼与权重。

use std::collections::HashMap;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use glam::{Mat4, Quat, Vec2, Vec3};

use crate::animation::fbx_parser::{parse_fbx, FbxNode, FbxProperty};
use crate::{MmdError, Result};

/// FBX 中的一具网格（顶点已按 位置/法线/UV 三元组去重）
pub(crate) struct FbxMesh {
    /// 所属 Model 名，对应 Unity 预制体中的 GameObject 名
    pub model_name: String,
    pub positions: Vec<Vec3>,
    pub normals: Vec<Vec3>,
    pub uvs: Vec<Vec2>,
    /// 三角形索引
    pub indices: Vec<u32>,
    /// 每个三角形所属的材质槽（0..material_slots.len()）
    pub triangle_material: Vec<u32>,
    /// 材质槽 → FBX 材质名
    pub material_slots: Vec<String>,
    /// 顶点 → [(骨骼序号, 权重)]
    pub skin: Vec<Vec<(usize, f32)>>,
}

/// FBX 中的一根骨骼
pub(crate) struct FbxBone {
    pub name: String,
    pub parent: i32,
    /// 绑定姿势下的世界矩阵
    pub world: Mat4,
}

/// 提取结果
pub(crate) struct FbxModelData {
    pub bones: Vec<FbxBone>,
    pub meshes: Vec<FbxMesh>,
}

/// 从 FBX 文件提取网格、骨骼与蒙皮
pub(crate) fn extract<P: AsRef<Path>>(path: P) -> Result<FbxModelData> {
    let file = File::open(path.as_ref())?;
    let mut reader = BufReader::new(file);
    let nodes = parse_fbx(&mut reader)?;

    let objects = find(&nodes, "Objects")
        .ok_or_else(|| MmdError::UnityPackage("FBX 缺少 Objects 节点".into()))?;
    let connections = find(&nodes, "Connections")
        .ok_or_else(|| MmdError::UnityPackage("FBX 缺少 Connections 节点".into()))?;

    // 索引所有对象
    let mut models: HashMap<i64, &FbxNode> = HashMap::new();
    let mut geometries: HashMap<i64, &FbxNode> = HashMap::new();
    let mut clusters: HashMap<i64, &FbxNode> = HashMap::new();
    let mut materials: HashMap<i64, String> = HashMap::new();
    let mut skins: HashMap<i64, ()> = HashMap::new();

    for child in &objects.children {
        let id = match child.properties.first().and_then(|p| p.as_i64()) {
            Some(v) => v,
            None => continue,
        };
        match child.name.as_str() {
            "Model" => {
                models.insert(id, child);
            }
            "Geometry" => {
                geometries.insert(id, child);
            }
            "Deformer" => match child.properties.get(2).and_then(|p| p.as_string()) {
                Some("Cluster") => {
                    clusters.insert(id, child);
                }
                Some("Skin") => {
                    skins.insert(id, ());
                }
                _ => {}
            },
            "Material" => {
                materials.insert(id, clean_name(child.properties.get(1)));
            }
            _ => {}
        }
    }

    // 连接关系
    let mut model_parent: HashMap<i64, i64> = HashMap::new();
    let mut geom_owner: HashMap<i64, i64> = HashMap::new();
    let mut model_materials: HashMap<i64, Vec<i64>> = HashMap::new();
    let mut cluster_bone: HashMap<i64, i64> = HashMap::new();
    let mut geom_skin: HashMap<i64, i64> = HashMap::new();
    let mut cluster_skin: HashMap<i64, i64> = HashMap::new();

    for conn in &connections.children {
        if conn.name != "C" || conn.properties.len() < 3 {
            continue;
        }
        if conn.properties[0].as_string() != Some("OO") {
            continue;
        }
        let (child, parent) = match (conn.properties[1].as_i64(), conn.properties[2].as_i64()) {
            (Some(c), Some(p)) => (c, p),
            _ => continue,
        };

        let child_is_model = models.contains_key(&child);
        let parent_is_model = models.contains_key(&parent);

        if child_is_model && parent_is_model {
            model_parent.insert(child, parent);
        } else if geometries.contains_key(&child) && parent_is_model {
            geom_owner.insert(child, parent);
        } else if materials.contains_key(&child) && parent_is_model {
            model_materials.entry(parent).or_default().push(child);
        } else if child_is_model && clusters.contains_key(&parent) {
            // Model → Cluster：骨骼模型挂在蒙皮簇之下
            cluster_bone.insert(parent, child);
        } else if skins.contains_key(&child) && geometries.contains_key(&parent) {
            // Skin → Geometry：蒙皮变形器挂在几何体之下
            geom_skin.insert(parent, child);
        } else if clusters.contains_key(&child) && skins.contains_key(&parent) {
            cluster_skin.insert(child, parent);
        }
    }

    // 骨骼：仅保留被蒙皮引用的模型，按 ID 排序保证稳定
    let mut bone_ids: Vec<i64> = cluster_bone.values().copied().collect();
    bone_ids.sort_unstable();
    bone_ids.dedup();

    let mut bone_index_of: HashMap<i64, usize> = HashMap::new();
    for (i, &id) in bone_ids.iter().enumerate() {
        bone_index_of.insert(id, i);
    }

    let mut world_cache: HashMap<i64, Mat4> = HashMap::new();
    let mut bones = Vec::with_capacity(bone_ids.len());
    for &bone_id in &bone_ids {
        let node = match models.get(&bone_id) {
            Some(n) => *n,
            None => continue,
        };
        let world = world_matrix(bone_id, &models, &model_parent, &mut world_cache, 0);
        // 向上寻找最近的骨骼祖先
        let mut cursor = model_parent.get(&bone_id).copied();
        let mut parent = -1;
        let mut guard = 0;
        while let Some(pid) = cursor {
            if let Some(&idx) = bone_index_of.get(&pid) {
                parent = idx as i32;
                break;
            }
            cursor = model_parent.get(&pid).copied();
            guard += 1;
            if guard > 256 {
                break;
            }
        }
        bones.push(FbxBone {
            name: clean_name(node.properties.get(1)),
            parent,
            world,
        });
    }

    // 网格
    let mut geom_ids: Vec<i64> = geom_owner.keys().copied().collect();
    geom_ids.sort_unstable();
    let mut meshes = Vec::new();
    for geom_id in geom_ids {
        let model_id = geom_owner[&geom_id];
        let geom = geometries[&geom_id];
        let model = match models.get(&model_id) {
            Some(m) => *m,
            None => continue,
        };
        let mesh_world = world_matrix(model_id, &models, &model_parent, &mut world_cache, 0);

        if let Some(mesh) = build_mesh(
            geom,
            clean_name(model.properties.get(1)),
            mesh_world,
            &materials,
            model_materials.get(&model_id),
            geom_skin.get(&geom_id).copied(),
            &clusters,
            &cluster_bone,
            &cluster_skin,
            &bone_index_of,
        ) {
            meshes.push(mesh);
        }
    }

    if bones.is_empty() && meshes.is_empty() {
        return Err(MmdError::UnityPackage("FBX 中既无骨骼也无网格".into()));
    }

    Ok(FbxModelData { bones, meshes })
}

#[allow(clippy::too_many_arguments)]
fn build_mesh(
    geom: &FbxNode,
    model_name: String,
    world: Mat4,
    materials: &HashMap<i64, String>,
    model_materials: Option<&Vec<i64>>,
    geom_skin: Option<i64>,
    clusters: &HashMap<i64, &FbxNode>,
    cluster_bone: &HashMap<i64, i64>,
    cluster_skin: &HashMap<i64, i64>,
    bone_index_of: &HashMap<i64, usize>,
) -> Option<FbxMesh> {
    // BlendShape 等非三角网格跳过
    if geom.properties.get(2).and_then(|p| p.as_string()) != Some("Mesh") {
        return None;
    }

    let positions_raw = geom
        .find_child("Vertices")
        .and_then(|n| n.properties.first())
        .and_then(|p| p.as_number_array())?;
    if positions_raw.len() < 3 {
        return None;
    }
    let source_vertex_count = positions_raw.len() / 3;

    let pvi = geom
        .find_child("PolygonVertexIndex")
        .and_then(|n| n.properties.first())
        .and_then(|p| p.as_int_array())
        .unwrap_or_default();
    if pvi.is_empty() {
        return None;
    }

    // 逐多边形顶点属性（法线 / UV）
    let normal_layer = read_polyvertex_layer(geom, "LayerElementNormal", "Normals", "NormalsIndex", 3);
    let uv_layer = read_polyvertex_layer(geom, "LayerElementUV", "UV", "UVIndex", 2);

    let poly_materials = read_polygon_materials(geom, pvi.len());

    // 材质槽压缩
    let mut used_slots: Vec<i64> = poly_materials.clone();
    used_slots.sort_unstable();
    used_slots.dedup();

    let fbx_material_names: Vec<String> = model_materials
        .map(|ids| {
            ids.iter()
                .map(|id| materials.get(id).cloned().unwrap_or_default())
                .collect()
        })
        .unwrap_or_default();

    let material_slots: Vec<String> = used_slots
        .iter()
        .map(|&slot| {
            fbx_material_names
                .get(slot as usize)
                .cloned()
                .unwrap_or_default()
        })
        .collect();

    // 逐多边形顶点生成顶点，按 (源顶点, 法线索引, UV索引) 去重
    let mut positions: Vec<Vec3> = Vec::new();
    let mut normals: Vec<Vec3> = Vec::new();
    let mut uvs: Vec<Vec2> = Vec::new();
    // 新顶点 → 源顶点序号
    let mut source_of: Vec<usize> = Vec::new();
    let mut dedupe: HashMap<(usize, i64, i64), u32> = HashMap::new();

    let mut indices: Vec<u32> = Vec::new();
    let mut triangle_material: Vec<u32> = Vec::new();

    let mut polygon: Vec<u32> = Vec::new();
    let mut poly_index = 0usize;

    for (poly_vertex, &raw) in pvi.iter().enumerate() {
        let closing = raw < 0;
        let source = if closing { (!raw) as usize } else { raw as usize };
        polygon.push(emit_vertex(
            source,
            poly_vertex,
            source_vertex_count,
            &positions_raw,
            &normal_layer,
            &uv_layer,
            world,
            &mut positions,
            &mut normals,
            &mut uvs,
            &mut source_of,
            &mut dedupe,
        ));

        if closing {
            let compact = used_slots
                .iter()
                .position(|&s| s == poly_materials[poly_index])
                .unwrap_or(0) as u32;
            for i in 1..polygon.len().saturating_sub(1) {
                indices.push(polygon[0]);
                indices.push(polygon[i]);
                indices.push(polygon[i + 1]);
                triangle_material.push(compact);
            }
            polygon.clear();
            poly_index += 1;
        }
    }

    if indices.is_empty() {
        return None;
    }

    // 蒙皮：按源顶点收集，再分配到去重后的顶点
    let mut source_skin: Vec<Vec<(usize, f32)>> = vec![Vec::new(); source_vertex_count];
    if let Some(skin_id) = geom_skin {
        let mut cluster_ids: Vec<i64> = cluster_skin.keys().copied().collect();
        cluster_ids.sort_unstable();
        for cluster_id in cluster_ids {
            if cluster_skin[&cluster_id] != skin_id {
                continue;
            }
            let bone_id = match cluster_bone.get(&cluster_id) {
                Some(&b) => b,
                None => continue,
            };
            let local_bone = match bone_index_of.get(&bone_id) {
                Some(&i) => i,
                None => continue,
            };
            let cluster = clusters[&cluster_id];
            let idx = cluster
                .find_child("Indexes")
                .and_then(|n| n.properties.first())
                .and_then(|p| p.as_int_array())
                .unwrap_or_default();
            let wts = cluster
                .find_child("Weights")
                .and_then(|n| n.properties.first())
                .and_then(|p| p.as_number_array())
                .unwrap_or_default();
            for (k, &vi) in idx.iter().enumerate() {
                let vi = vi as usize;
                if vi >= source_vertex_count || k >= wts.len() {
                    continue;
                }
                let w = wts[k] as f32;
                if w > 0.0 {
                    source_skin[vi].push((local_bone, w));
                }
            }
        }
    }

    let skin: Vec<Vec<(usize, f32)>> = source_of
        .iter()
        .map(|&s| {
            let mut list = source_skin[s].clone();
            normalize_weights(&mut list);
            list
        })
        .collect();

    Some(FbxMesh {
        model_name,
        positions,
        normals,
        uvs,
        indices,
        triangle_material,
        material_slots,
        skin,
    })
}

/// 保留权重最大的四根骨骼并归一化
fn normalize_weights(list: &mut Vec<(usize, f32)>) {
    list.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    list.truncate(4);
    let total: f32 = list.iter().map(|(_, w)| *w).sum();
    if total > 1e-6 {
        for (_, w) in list.iter_mut() {
            *w /= total;
        }
    } else {
        list.clear();
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_vertex(
    source: usize,
    poly_vertex: usize,
    source_vertex_count: usize,
    positions_raw: &[f64],
    normal_layer: &Option<PolyVertexLayer>,
    uv_layer: &Option<PolyVertexLayer>,
    world: Mat4,
    positions: &mut Vec<Vec3>,
    normals: &mut Vec<Vec3>,
    uvs: &mut Vec<Vec2>,
    source_of: &mut Vec<usize>,
    dedupe: &mut HashMap<(usize, i64, i64), u32>,
) -> u32 {
    let safe_source = source.min(source_vertex_count.saturating_sub(1));

    let normal_index = normal_layer
        .as_ref()
        .map(|l| l.index_at(poly_vertex))
        .unwrap_or(-1);
    let uv_index = uv_layer
        .as_ref()
        .map(|l| l.index_at(poly_vertex))
        .unwrap_or(-1);

    let key = (safe_source, normal_index, uv_index);
    if let Some(&existing) = dedupe.get(&key) {
        return existing;
    }

    let p = Vec3::new(
        positions_raw[safe_source * 3] as f32,
        positions_raw[safe_source * 3 + 1] as f32,
        positions_raw[safe_source * 3 + 2] as f32,
    );
    positions.push(world.transform_point3(p));

    let n = normal_layer
        .as_ref()
        .map(|l| l.vec3_at(poly_vertex))
        .unwrap_or(Vec3::Y);
    normals.push(world.transform_vector3(n).normalize_or_zero());

    let uv = uv_layer
        .as_ref()
        .map(|l| l.vec2_at(poly_vertex))
        .unwrap_or(Vec2::ZERO);
    uvs.push(uv);

    let index = positions.len() as u32 - 1;
    source_of.push(safe_source);
    dedupe.insert(key, index);
    index
}

/// 逐多边形顶点的属性层
struct PolyVertexLayer {
    /// 每个多边形顶点对应的数据下标
    indices: Vec<i64>,
    /// 原始数据
    values: Vec<f64>,
}

impl PolyVertexLayer {
    fn index_at(&self, poly_vertex: usize) -> i64 {
        self.indices
            .get(poly_vertex)
            .copied()
            .unwrap_or(-1)
    }

    fn vec3_at(&self, poly_vertex: usize) -> Vec3 {
        let idx = self.index_at(poly_vertex);
        if idx < 0 {
            return Vec3::Y;
        }
        let base = idx as usize * 3;
        if base + 2 >= self.values.len() {
            return Vec3::Y;
        }
        Vec3::new(
            self.values[base] as f32,
            self.values[base + 1] as f32,
            self.values[base + 2] as f32,
        )
    }

    fn vec2_at(&self, poly_vertex: usize) -> Vec2 {
        let idx = self.index_at(poly_vertex);
        if idx < 0 {
            return Vec2::ZERO;
        }
        let base = idx as usize * 2;
        if base + 1 >= self.values.len() {
            return Vec2::ZERO;
        }
        Vec2::new(self.values[base] as f32, self.values[base + 1] as f32)
    }
}

fn read_polyvertex_layer(
    geom: &FbxNode,
    layer: &str,
    values_key: &str,
    index_key: &str,
    stride: usize,
) -> Option<PolyVertexLayer> {
    let node = geom.find_child(layer)?;
    let values = node
        .find_child(values_key)?
        .properties
        .first()?
        .as_number_array()?;
    let direct = node
        .find_child("ReferenceInformationType")
        .and_then(|n| n.properties.first())
        .and_then(|p| p.as_string())
        .unwrap_or("Direct");

    let indices = if direct == "IndexToDirect" {
        node.find_child(index_key)?
            .properties
            .first()?
            .as_int_array()?
    } else {
        // Direct：多边形顶点序号即数据下标
        (0..(values.len() / stride) as i64).collect()
    };

    Some(PolyVertexLayer { indices, values })
}

fn read_polygon_materials(geom: &FbxNode, polygon_count: usize) -> Vec<i64> {
    let layer = match geom.find_child("LayerElementMaterial") {
        Some(l) => l,
        None => return vec![0; polygon_count],
    };
    let mapping = layer
        .find_child("MappingInformationType")
        .and_then(|n| n.properties.first())
        .and_then(|p| p.as_string())
        .unwrap_or("AllSame");
    let values = layer
        .find_child("Materials")
        .and_then(|n| n.properties.first())
        .and_then(|p| p.as_int_array())
        .unwrap_or_default();

    if mapping == "AllSame" {
        return vec![values.first().copied().unwrap_or(0); polygon_count];
    }
    (0..polygon_count)
        .map(|i| values.get(i).copied().unwrap_or(0))
        .collect()
}

fn find<'a>(nodes: &'a [FbxNode], name: &str) -> Option<&'a FbxNode> {
    nodes.iter().find(|n| n.name == name)
}

fn clean_name(prop: Option<&FbxProperty>) -> String {
    let raw = prop.and_then(|p| p.as_string()).unwrap_or("");
    // FBX 的 Model / Geometry 名形如 "Body\u{0}\u{1}Model"
    raw.split('\u{0}').next().unwrap_or(raw).trim().to_string()
}

fn world_matrix(
    id: i64,
    models: &HashMap<i64, &FbxNode>,
    parents: &HashMap<i64, i64>,
    cache: &mut HashMap<i64, Mat4>,
    depth: u32,
) -> Mat4 {
    if let Some(m) = cache.get(&id) {
        return *m;
    }
    if depth > 256 {
        return Mat4::IDENTITY;
    }
    let node = match models.get(&id) {
        Some(n) => *n,
        None => return Mat4::IDENTITY,
    };
    let local = local_matrix(node);
    let world = match parents.get(&id) {
        Some(&p) => world_matrix(p, models, parents, cache, depth + 1) * local,
        None => local,
    };
    cache.insert(id, world);
    world
}

/// 由 Properties70 计算局部变换矩阵
fn local_matrix(node: &FbxNode) -> Mat4 {
    let props = node.find_child("Properties70");

    let get = |name: &str, default: [f32; 3]| -> [f32; 3] {
        props
            .and_then(|p70| {
                p70.children.iter().find_map(|p| {
                    if p.name == "P"
                        && p.properties.first().and_then(|v| v.as_string()) == Some(name)
                    {
                        let mut out = default;
                        for (k, slot) in out.iter_mut().enumerate() {
                            if let Some(v) = p.properties.get(4 + k).and_then(|v| v.as_f64()) {
                                *slot = v as f32;
                            }
                        }
                        Some(out)
                    } else {
                        None
                    }
                })
            })
            .unwrap_or(default)
    };

    let translation = get("Lcl Translation", [0.0, 0.0, 0.0]);
    let rotation = get("Lcl Rotation", [0.0, 0.0, 0.0]);
    let scaling = get("Lcl Scaling", [1.0, 1.0, 1.0]);
    let pre_rotation = get("PreRotation", [0.0, 0.0, 0.0]);
    let post_rotation = get("PostRotation", [0.0, 0.0, 0.0]);
    let rotation_offset = get("RotationOffset", [0.0, 0.0, 0.0]);
    let rotation_pivot = get("RotationPivot", [0.0, 0.0, 0.0]);

    let order = props
        .and_then(|p70| {
            p70.children.iter().find_map(|p| {
                if p.name == "P"
                    && p.properties.first().and_then(|v| v.as_string()) == Some("RotationOrder")
                {
                    p.properties.get(4).and_then(|v| v.as_f64()).map(|v| v as i32)
                } else {
                    None
                }
            })
        })
        .unwrap_or(0);

    let mut m = Mat4::from_translation(Vec3::from_array(translation));
    m *= euler_matrix(rotation_offset, order);
    m *= Mat4::from_translation(Vec3::from_array(rotation_pivot));
    m *= euler_matrix(pre_rotation, order);
    m *= euler_matrix(rotation, order);
    m *= euler_matrix(
        [-post_rotation[0], -post_rotation[1], -post_rotation[2]],
        order,
    );
    m *= Mat4::from_translation(-Vec3::from_array(rotation_pivot));
    m * Mat4::from_scale(Vec3::from_array(scaling))
}

/// FBX 欧拉角（度）→ 旋转矩阵
fn euler_matrix(degrees: [f32; 3], order: i32) -> Mat4 {
    let rx = Quat::from_rotation_x(degrees[0].to_radians());
    let ry = Quat::from_rotation_y(degrees[1].to_radians());
    let rz = Quat::from_rotation_z(degrees[2].to_radians());
    let q = match order {
        0 => rz * ry * rx,
        1 => ry * rz * rx,
        2 => rx * rz * ry,
        3 => rz * rx * ry,
        4 => ry * rx * rz,
        _ => rx * ry * rz,
    };
    Mat4::from_quat(q)
}
