//! Unity / FBX 骨骼名 → MMD 日文骨骼名映射
//!
//! Unity 系人物模型多用 `Hips`、`UpperArm_L`、`Pinky_01_L` 一类的英文名，
//! 而 VMD 动画以日文骨骼名为准，故须经此表转写。

/// Unity / FBX 骨骼名 → MMD 日文骨骼名
///
/// 无对应者返回 None，该骨骼保持原名（不影响蒙皮，只是不受 VMD 驱动）。
pub fn unity_to_mmd_bone_name(name: &str) -> Option<&'static str> {
    // 去掉 Unity 的重复后缀，如 "Ear_L.001"
    let base = name.split('.').next().unwrap_or(name);

    let mapped = match base {
        // === 躯干 ===
        "Hips" => "下半身",
        "Spine" => "上半身",
        "Chest" => "上半身2",
        "UpperChest" => "上半身3",
        "Neck" => "首",
        "Head" => "頭",
        "Jaw" => "あご",

        // === 左臂 ===
        "Shoulder_L" => "左肩",
        "UpperArm_L" => "左腕",
        "LowerArm_L" => "左ひじ",
        "Hand_L" => "左手首",

        // === 右臂 ===
        "Shoulder_R" => "右肩",
        "UpperArm_R" => "右腕",
        "LowerArm_R" => "右ひじ",
        "Hand_R" => "右手首",

        // === 左腿 ===
        "UpperLeg_L" => "左足",
        "LowerLeg_L" => "左ひざ",
        "Foot_L" => "左足首",
        "Toe_Base_L" => "左つま先",

        // === 右腿 ===
        "UpperLeg_R" => "右足",
        "LowerLeg_R" => "右ひざ",
        "Foot_R" => "右足首",
        "Toe_Base_R" => "右つま先",

        // === 左手 ===
        "Thumb_01_L" => "左親指１",
        "Thumb_02_L" => "左親指２",
        "Index_01_L" => "左人指１",
        "Index_02_L" => "左人指２",
        "Index_03_L" => "左人指３",
        "Middle_01_L" => "左中指１",
        "Middle_02_L" => "左中指２",
        "Middle_03_L" => "左中指３",
        "Ring_01_L" => "左薬指１",
        "Ring_02_L" => "左薬指２",
        "Ring_03_L" => "左薬指３",
        "Pinky_01_L" => "左小指１",
        "Pinky_02_L" => "左小指２",
        "Pinky_03_L" => "左小指３",

        // === 右手 ===
        "Thumb_01_R" => "右親指１",
        "Thumb_02_R" => "右親指２",
        "Index_01_R" => "右人指１",
        "Index_02_R" => "右人指２",
        "Index_03_R" => "右人指３",
        "Middle_01_R" => "右中指１",
        "Middle_02_R" => "右中指２",
        "Middle_03_R" => "右中指３",
        "Ring_01_R" => "右薬指１",
        "Ring_02_R" => "右薬指２",
        "Ring_03_R" => "右薬指３",
        "Pinky_01_R" => "右小指１",
        "Pinky_02_R" => "右小指２",
        "Pinky_03_R" => "右小指３",

        _ => return None,
    };

    Some(mapped)
}

/// 判断是否为眼骨（Unity 常以 Eye_L / Eye_R 命名）
#[cfg_attr(not(test), allow(dead_code))]
pub fn unity_eye_bone(name: &str) -> Option<bool> {
    let base = name.split('.').next().unwrap_or(name);
    match base {
        "Eye_L" => Some(true),
        "Eye_R" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_core_bones() {
        assert_eq!(unity_to_mmd_bone_name("Hips"), Some("下半身"));
        assert_eq!(unity_to_mmd_bone_name("UpperArm_L"), Some("左腕"));
        assert_eq!(unity_to_mmd_bone_name("Foot_R"), Some("右足首"));
        assert_eq!(unity_to_mmd_bone_name("Pinky_03_L"), Some("左小指３"));
    }

    #[test]
    fn strips_numeric_suffix() {
        assert_eq!(unity_to_mmd_bone_name("Ear_L.001"), None);
        assert_eq!(unity_to_mmd_bone_name("Head.002"), Some("頭"));
    }
}
