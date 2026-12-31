//! Bone hierarchy to world transforms, the only place animation touches rendering.

use crate::animation::Animation;
use crate::ir::Model;
use crate::math::{bedrock_rotation, dot, Affine};
use crate::wearer::DRAPE_CLOCK;

const DRAPE_GAP_SECONDS: f32 = 0.5;

/// In file-space units and signs. `world_transforms` converts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BonePose {
    /// Degrees, added to the rest rotation.
    pub rotation: [f32; 3],
    /// Model units, offsetting the pivot.
    pub position: [f32; 3],
    pub scale: [f32; 3],
}

impl Default for BonePose {
    fn default() -> Self {
        BonePose {
            rotation: [0.0; 3],
            position: [0.0; 3],
            scale: [1.0; 3],
        }
    }
}

#[derive(Clone, Debug)]
pub struct Pose(pub Vec<BonePose>);

impl Pose {
    pub fn rest(model: &Model) -> Pose {
        Pose(vec![BonePose::default(); model.bones.len()])
    }

    pub fn reset(&mut self) {
        self.0.fill(BonePose::default());
    }
}

pub const POSE_CHANNELS: usize = 3;

pub fn held_channels(
    animations: &[Animation],
    groups: &[(&[Vec<Option<usize>>], usize)],
) -> Vec<u32> {
    let mut held: Vec<u32> = groups
        .iter()
        .flat_map(|&(binds, first)| {
            animations
                .iter()
                .zip(binds)
                .flat_map(move |(animation, bind)| {
                    animation
                        .keyed_channels(bind)
                        .map(move |channel| first * POSE_CHANNELS + channel)
                })
        })
        .filter_map(|channel| u32::try_from(channel).ok())
        .collect();
    held.sort_unstable();
    held.dedup();
    held
}

fn channel_of(bone: &BonePose, kind: usize) -> [f32; 3] {
    match kind {
        0 => bone.rotation,
        1 => bone.position,
        _ => bone.scale,
    }
}

fn channel_mut(bone: &mut BonePose, kind: usize) -> &mut [f32; 3] {
    match kind {
        0 => &mut bone.rotation,
        1 => &mut bone.position,
        _ => &mut bone.scale,
    }
}

pub fn hold_channels(held: &[u32], bones: &[BonePose], props: &[BonePose], out: &mut [[f32; 3]]) {
    for (&code, slot) in held.iter().zip(out) {
        let (bone, kind) = (code as usize / POSE_CHANNELS, code as usize % POSE_CHANNELS);
        let pose = match bone.checked_sub(bones.len()) {
            None => bones.get(bone),
            Some(prop) => props.get(prop),
        };
        if let Some(pose) = pose {
            *slot = channel_of(pose, kind);
        }
    }
}

pub fn restore_channels(
    held: &[u32],
    stored: &[[f32; 3]],
    bones: &mut [BonePose],
    props: &mut [BonePose],
) {
    bones.fill(BonePose::default());
    props.fill(BonePose::default());
    for (&code, value) in held.iter().zip(stored) {
        let (bone, kind) = (code as usize / POSE_CHANNELS, code as usize % POSE_CHANNELS);
        let pose = match bone.checked_sub(bones.len()) {
            None => bones.get_mut(bone),
            Some(prop) => props.get_mut(prop),
        };
        if let Some(pose) = pose {
            *channel_mut(pose, kind) = *value;
        }
    }
}

/// One per bone. `external` resolves parents outside this model, e.g. an attachable's `head`.
pub fn world_transforms<F>(model: &Model, pose: Option<&Pose>, external: F, out: &mut Vec<Affine>)
where
    F: FnMut(&str) -> Option<Affine>,
{
    world_transforms_carried(model, pose, external, &[], out);
}

pub fn world_transforms_carried<F>(
    model: &Model,
    pose: Option<&Pose>,
    mut external: F,
    carried: &[(usize, usize)],
    out: &mut Vec<Affine>,
) where
    F: FnMut(&str) -> Option<Affine>,
{
    world_transforms_resolved(
        model,
        pose,
        |bone| external(model.bones[bone].parent_name.as_deref()?),
        carried,
        None,
        out,
    );
}

pub fn world_transforms_resolved<F>(
    model: &Model,
    pose: Option<&Pose>,
    mut external: F,
    carried: &[(usize, usize)],
    mut legs: Option<Legs<'_>>,
    out: &mut Vec<Affine>,
) where
    F: FnMut(usize) -> Option<Affine>,
{
    out.clear();
    out.reserve(model.bones.len());

    for (i, bone) in model.bones.iter().enumerate() {
        let p = pose.and_then(|p| p.0.get(i)).copied().unwrap_or_default();

        let rotation = bedrock_rotation([
            bone.rotation[0] + p.rotation[0],
            bone.rotation[1] + p.rotation[1],
            bone.rotation[2] + p.rotation[2],
        ]);

        // File-space offsets (see `bedrock::to_ir`).
        let local = Affine::translation(crate::bedrock::to_ir(p.position)).mul(&Affine::about(
            bone.pivot,
            &rotation.mul(&Affine::scale(p.scale)),
        ));

        let carrier = carried
            .iter()
            .find(|&&(child, carrier)| child == i && carrier < i)
            .map(|&(_, carrier)| carrier);
        let parent = match carrier.or(bone.parent) {
            // Bones are topologically sorted, so the parent is already done.
            Some(idx) => out[idx],
            None => bone
                .parent_name
                .as_ref()
                .and_then(|_| external(i))
                .unwrap_or(Affine::IDENTITY),
        };

        let local = match (bone.drape, &mut legs) {
            (Some(drape), Some(legs)) => {
                let swing = drape.swing(legs.reach(&parent, drape.fall));
                Affine::about(bone.pivot, &Affine::rot_x(-swing.to_radians())).mul(&local)
            }
            _ => local,
        };

        out.push(parent.mul(&local));
    }
}

/// The wearer's legs, and how far they still hold up the cloth draped over them.
pub struct Legs<'a> {
    right: Affine,
    left: Affine,
    held: Option<(&'a mut [f32], f32)>,
    lifted: Option<[f32; 4]>,
    /// The last frame asked about. Bones side by side share one.
    last: Option<(Affine, [f32; 4])>,
}

impl<'a> Legs<'a> {
    /// `held` is the wearer's drape record and its clock. Without it the cloth follows the legs exactly.
    pub fn new(right: Affine, left: Affine, held: Option<(&'a mut [f32], f32)>) -> Self {
        Legs {
            right,
            left,
            held,
            lifted: None,
            last: None,
        }
    }

    /// The first draped bone sets what the legs hold. Bones in other frames still never sink into a leg.
    fn reach(&mut self, frame: &Affine, fall: f32) -> [f32; 4] {
        if let Some((_, reach)) = self.last.filter(|(last, _)| last == frame) {
            return reach;
        }
        let [right, left] = [&self.right, &self.left].map(|leg| leg_swing(frame, leg));
        let legs = [right, -right, left, -left].map(|v| v.max(0.0));
        let held = &mut self.held;
        let lifted = *self.lifted.get_or_insert_with(|| match held {
            Some((record, now)) => sink(record, *now, legs, fall),
            None => legs,
        });
        let reach = std::array::from_fn(|i| legs[i].max(lifted[i]));
        self.last = Some((*frame, reach));
        reach
    }
}

/// Lifts at once and sinks like a critically damped spring, the same at any frame rate.
fn sink(record: &mut [f32], now: f32, legs: [f32; 4], fall: f32) -> [f32; 4] {
    let Some((state, [clock])) = record.split_at_mut_checked(DRAPE_CLOCK) else {
        return legs;
    };
    let dt = now - *clock;
    *clock = now;
    let (at, speed) = state.split_at_mut(4);
    if !(0.0..=DRAPE_GAP_SECONDS).contains(&dt) {
        at.copy_from_slice(&legs);
        speed.fill(0.0);
        return legs;
    }
    let decay = libm::expf(-fall * dt);
    std::array::from_fn(|i| {
        let pull = speed[i] + fall * at[i];
        let next = (at[i] + pull * dt) * decay;
        speed[i] = (speed[i] - fall * pull * dt) * decay;
        at[i] = next;
        if next < legs[i] {
            (at[i], speed[i]) = (legs[i], 0.0);
        }
        at[i]
    })
}

/// Degrees `leg` points forward of straight down, seen from `frame`.
fn leg_swing(frame: &Affine, leg: &Affine) -> f32 {
    let down = leg.vector([0.0, -1.0, 0.0]);
    let along = |axis| dot(down, frame.vector(axis));
    libm::atan2f(along([0.0, 0.0, 1.0]), along([0.0, -1.0, 0.0])).to_degrees()
}

pub fn inverse(a: &Affine) -> Option<Affine> {
    let m = &a.0;
    let c00 = m[5] * m[10] - m[6] * m[9];
    let c01 = m[6] * m[8] - m[4] * m[10];
    let c02 = m[4] * m[9] - m[5] * m[8];
    let det = m[0] * c00 + m[1] * c01 + m[2] * c02;
    if !det.is_finite() || det.abs() < 1e-12 {
        return None;
    }
    let d = 1.0 / det;
    let linear = [
        c00 * d,
        (m[2] * m[9] - m[1] * m[10]) * d,
        (m[1] * m[6] - m[2] * m[5]) * d,
        c01 * d,
        (m[0] * m[10] - m[2] * m[8]) * d,
        (m[2] * m[4] - m[0] * m[6]) * d,
        c02 * d,
        (m[1] * m[8] - m[0] * m[9]) * d,
        (m[0] * m[5] - m[1] * m[4]) * d,
    ];
    let t = [m[3], m[7], m[11]];
    let mut out = [0.0f32; 12];
    for r in 0..3 {
        let row = &linear[r * 3..r * 3 + 3];
        out[r * 4..r * 4 + 3].copy_from_slice(row);
        out[r * 4 + 3] = -(row[0] * t[0] + row[1] * t[1] + row[2] * t[2]);
    }
    Some(Affine(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::player::{self, Arms};

    fn transforms(model: &Model, pose: Option<&Pose>) -> Vec<Affine> {
        let mut out = Vec::new();
        world_transforms(model, pose, |_| None, &mut out);
        out
    }

    #[test]
    fn a_draped_bone_swings_with_the_leg_from_the_frame_it_hangs_in() {
        let model = crate::bedrock::parse_one(
            r#"{"minecraft:geometry":[{"description":{"identifier":"geometry.a"},"bones":[
                {"name":"hem","pivot":[0,12,0],"polyplus:drape":{"rightLeg":[20,null],"leftLeg":[20,null]}}]}]}"#,
        )
        .unwrap();
        let hem = |lean: f32, right: f32, left: f32| {
            let leg = |deg: f32| crate::math::Affine::rot_x(-(deg + lean).to_radians());
            let mut parented = model.clone();
            parented.bones[0].parent_name = Some("body".into());
            let mut out = Vec::new();
            super::world_transforms_resolved(
                &parented,
                None,
                |_| Some(crate::math::Affine::rot_x(-lean.to_radians())),
                &[],
                Some(super::Legs::new(leg(right), leg(left), None)),
                &mut out,
            );
            let down = out[0].vector([0.0, -1.0, 0.0]);
            down[2].atan2(-down[1]).to_degrees() - lean
        };
        for lean in [0.0, 30.0] {
            assert!((hem(lean, 65.0, -65.0) - 45.0).abs() < 1e-3);
            assert!((hem(lean, -65.0, 50.0) - 30.0).abs() < 1e-3);
            assert!(hem(lean, 10.0, -65.0).abs() < 1e-3);
        }
    }

    #[test]
    fn draped_cloth_lifts_at_once_and_sinks_slowly_at_any_frame_rate() {
        let sunk = |fps: u32| {
            let mut record = [0.0; crate::wearer::DRAPE_FLOATS];
            record[super::DRAPE_CLOCK] = crate::wearer::TIME_NEVER;
            let up = [60.0, 0.0, 0.0, 0.0];
            super::sink(&mut record, 0.0, [0.0; 4], 2.0);
            assert_eq!(super::sink(&mut record, 0.01, up, 2.0), up);
            assert_eq!(super::sink(&mut record, 0.01, [0.0; 4], 2.0), up);
            let mut last = up;
            for frame in 1..=fps {
                last = super::sink(&mut record, 0.01 + frame as f32 / fps as f32, [0.0; 4], 2.0);
            }
            assert_eq!(super::sink(&mut record, 90.0, [0.0; 4], 2.0), [0.0; 4]);
            last[0]
        };
        assert!((sunk(30) - 60.0 * 3.0 * (-2.0f32).exp()).abs() < 0.05);
        assert!((sunk(30) - sunk(240)).abs() < 0.05);
    }

    #[test]
    fn rotation_leaves_the_pivot_where_it_was() {
        let model = player::model(Arms::Wide);
        let head = model.bone("head").unwrap();
        let mut pose = Pose::rest(&model);
        pose.0[head].rotation = [30.0, 45.0, 10.0];

        let pivot = model.bones[head].pivot;
        let moved = transforms(&model, Some(&pose))[head].point(pivot);
        for i in 0..3 {
            assert!((moved[i] - pivot[i]).abs() < 1e-4, "{moved:?} vs {pivot:?}");
        }
    }

    #[test]
    fn child_bones_inherit_their_parent() {
        let model = player::model(Arms::Wide);
        let (head, hat) = (model.bone("head").unwrap(), model.bone("hat").unwrap());
        let mut pose = Pose::rest(&model);
        pose.0[head].position = [0.0, 5.0, 0.0];

        let out = transforms(&model, Some(&pose));
        let hat_origin = out[hat].point([0.0; 3]);
        assert!((hat_origin[1] - 5.0).abs() < 1e-4, "{hat_origin:?}");
    }

    fn hand(pose_rotation: [f32; 3]) -> ([f32; 3], [f32; 3]) {
        let model = player::model(Arms::Wide);
        let arm = model.bone("rightArm").unwrap();
        let mut pose = Pose::rest(&model);
        pose.0[arm].rotation = pose_rotation;
        let pivot = model.bones[arm].pivot;
        let hand =
            transforms(&model, Some(&pose))[arm].point([pivot[0], pivot[1] - 10.0, pivot[2]]);
        (hand, pivot)
    }

    /// Pinned to Java's zombie pose (`xRot = -90deg`, arms ahead). Emotes use the same signs.
    #[test]
    fn negative_x_raises_an_arm_forward() {
        let ([_, y, z], pivot) = hand([-90.0, 0.0, 0.0]);
        assert!(
            (y - pivot[1]).abs() < 1e-3 && z > 9.9,
            "forward is +Z: y={y} z={z}"
        );
    }

    /// As Java's idle sway (positive `zRot`). In IR the right is -X.
    #[test]
    fn positive_z_swings_the_right_arm_outward() {
        let ([x, ..], pivot) = hand([0.0, 0.0, 30.0]);
        assert!(x < pivot[0], "outward is further -X: {x} vs {}", pivot[0]);
    }

    #[test]
    fn animated_positions_follow_the_file_axes() {
        let model = player::model(Arms::Wide);
        let head = model.bone("head").unwrap();
        let mut pose = Pose::rest(&model);
        pose.0[head].position = [0.0, 0.0, 3.0];
        let moved = transforms(&model, Some(&pose))[head].point([0.0; 3]);
        assert_eq!(moved, [0.0, 0.0, -3.0], "file +Z is backwards");
    }
}
