//! unitypackage 加载实测
//!
//! 用法：cargo run --release --example unitypackage_probe -- <包路径>

use mmd_engine::model::load_unitypackage;

fn main() {
    let path = match std::env::args().nth(1) {
        Some(p) => p,
        None => {
            eprintln!("用法: unitypackage_probe <包路径>");
            std::process::exit(2);
        }
    };

    println!("加载: {}", path);
    match load_unitypackage(&path) {
        Ok(mut model) => {
            println!("=== 加载成功 ===");
            println!("名称: {}", model.name);
            println!("顶点: {}", model.vertex_count());
            println!("三角形: {}", model.index_count() / 3);
            println!("材质: {}", model.material_count());
            println!("子网格: {}", model.submeshes.len());
            println!("骨骼: {}", model.bone_manager.bone_count());
            println!("贴图: {}", model.texture_paths.len());

            println!("\n--- 材质 ---");
            for (i, m) in model.materials.iter().enumerate() {
                println!(
                    "[{}] {} tex={} diffuse=({:.2},{:.2},{:.2},{:.2})",
                    i, m.name, m.texture_index, m.diffuse.x, m.diffuse.y, m.diffuse.z, m.diffuse.w
                );
            }

            println!("\n--- 贴图路径 ---");
            for (i, p) in model.texture_paths.iter().enumerate() {
                let exists = std::path::Path::new(p).exists();
                println!("[{}] {} (存在: {})", i, p, exists);
            }

            println!("\n--- 骨骼 ---");
            for i in 0..model.bone_manager.bone_count().min(12) {
                if let Some(b) = model.bone_manager.get_bone(i) {
                    let p = b.initial_position;
                    println!("[{}] {} parent={} pos=({:.2},{:.2},{:.2})", i, b.name, b.parent_index, p.x, p.y, p.z);
                }
            }

            println!("\n--- 顶点范围 ---");
            let mut min = glam::Vec3::splat(f32::MAX);
            let mut max = glam::Vec3::splat(f32::MIN);
            for v in &model.vertices {
                min = min.min(v.position);
                max = max.max(v.position);
            }
            println!("min=({:.2},{:.2},{:.2})", min.x, min.y, min.z);
            println!("max=({:.2},{:.2},{:.2})", max.x, max.y, max.z);
            println!("身高约: {:.2}", max.y - min.y);

            println!("\n--- 蒙皮统计 ---");
            let mut bdef1 = 0usize;
            let mut bdef4 = 0usize;
            let mut other = 0usize;
            let mut bad_bone = 0usize;
            let bone_count = model.bone_manager.bone_count();
            let mut weight_sum_bad = 0usize;
            for w in &model.weights {
                match w {
                    mmd_engine::model::VertexWeight::Bdef1 { bone } => {
                        bdef1 += 1;
                        if *bone < 0 || *bone as usize >= bone_count {
                            bad_bone += 1;
                        }
                    }
                    mmd_engine::model::VertexWeight::Bdef4 { bones, weights } => {
                        bdef4 += 1;
                        let sum: f32 = weights.iter().sum();
                        if (sum - 1.0).abs() > 0.01 {
                            weight_sum_bad += 1;
                        }
                        for b in bones {
                            if *b < 0 || *b as usize >= bone_count {
                                bad_bone += 1;
                                break;
                            }
                        }
                    }
                    _ => other += 1,
                }
            }
            println!("BDEF1: {}  BDEF4: {}  其他: {}", bdef1, bdef4, other);
            println!("骨骼索引越界: {}", bad_bone);
            println!("权重和异常: {}", weight_sum_bad);

            println!("\n--- 骨骼层级完整性 ---");
            let mut roots = 0;
            let mut cycle = 0;
            for i in 0..bone_count {
                if let Some(b) = model.bone_manager.get_bone(i) {
                    if b.parent_index < 0 {
                        roots += 1;
                    } else if b.parent_index as usize >= bone_count || b.parent_index as usize == i {
                        cycle += 1;
                    }
                }
            }
            println!("根骨骼: {}  异常父索引: {}", roots, cycle);

            println!("\n--- 骨骼名清单 ---");
            let mut names: Vec<String> = Vec::new();
            for i in 0..bone_count {
                if let Some(b) = model.bone_manager.get_bone(i) {
                    names.push(b.name.clone());
                }
            }
            names.sort();
            println!("{}", names.join(", "));

            println!("\n--- 绑定姿势蒙皮校验 ---");
            let mats = model.bone_manager.get_skinning_matrices();
            let mut max_dev = 0.0f32;
            for m in mats {
                let id = glam::Mat4::IDENTITY;
                for k in 0..16 {
                    let d = (m.to_cols_array()[k] - id.to_cols_array()[k]).abs();
                    if d > max_dev {
                        max_dev = d;
                    }
                }
            }
            println!("绑定姿势蒙皮矩阵与单位阵最大偏差: {:.6}", max_dev);

            println!("\n--- 父子位置一致性 ---");
            let mut bad = 0;
            for i in 0..bone_count {
                if let Some(b) = model.bone_manager.get_bone(i) {
                    if b.parent_index >= 0 {
                        let pi = b.parent_index as usize;
                        if let Some(p) = model.bone_manager.get_bone(pi) {
                            let d = (b.initial_position - p.initial_position).length();
                            if d < 1e-4 {
                                bad += 1;
                            }
                        }
                    }
                }
            }
            println!("与父骨骼位置重合的子骨骼数: {}", bad);

            // ===== 动画驱动校验：转动上腕，检查手臂顶点是否跟随 =====
            println!("\n--- 动画驱动校验 ---");
            let left_arm = model.bone_manager.find_bone_by_name("左腕");
            let right_arm = model.bone_manager.find_bone_by_name("右腕");
            println!("左腕索引: {:?}  右腕索引: {:?}", left_arm, right_arm);

            if let Some(arm_idx) = left_arm {
                // 记录绑定姿势下手臂末端附近的顶点位置
                let hand_idx = model.bone_manager.find_bone_by_name("左手首");
                let hand_pos = hand_idx
                    .and_then(|i| model.bone_manager.get_bone(i))
                    .map(|b| b.initial_position);

                // 旋转上腕 60 度，走完整骨骼更新流程（含蒙皮矩阵计算）
                // 注意：begin_animation 会清空动画状态，故旋转须在其后设置
                model.begin_animation();
                model.bone_manager.set_bone_rotation(
                    arm_idx,
                    glam::Quat::from_rotation_z(60f32.to_radians()),
                );
                model.update_node_animation(false);
                model.end_animation();
                model.update();

                let new_hand_pos = hand_idx
                    .and_then(|i| model.bone_manager.get_bone(i))
                    .map(|b| b.position());

                if let (Some(before), Some(after)) = (hand_pos, new_hand_pos) {
                    println!(
                        "左手首 位置: ({:.2},{:.2},{:.2}) → ({:.2},{:.2},{:.2})  位移 {:.2}",
                        before.x,
                        before.y,
                        before.z,
                        after.x,
                        after.y,
                        after.z,
                        (after - before).length()
                    );
                }

                // 检查顶点是否真的动过
                let mut moved = 0usize;
                let mut max_move = 0.0f32;
                for (i, v) in model.vertices.iter().enumerate() {
                    if i >= model.update_positions.len() {
                        break;
                    }
                    let d = (model.update_positions[i] - v.position).length();
                    if d > 0.01 {
                        moved += 1;
                        if d > max_move {
                            max_move = d;
                        }
                    }
                }
                println!("旋转后位移顶点数: {}  最大位移: {:.3}", moved, max_move);
            }
        }
        Err(e) => {
            eprintln!("=== 加载失败 ===");
            eprintln!("{}", e);
            std::process::exit(1);
        }
    }
}
