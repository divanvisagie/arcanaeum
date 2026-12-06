//! Choosing triangles of a garment to cut away (ADR-0054): the pure part of the Cut tool, so it can be tested without a window.
//!
//! A triangle is named by its number in the mesh as loaded ([`Scene::indices`] divided by three), the numbering a saved edit uses.
//! Only triangles that are still there (not cut away) can be chosen.

use std::collections::{BTreeSet, HashMap};

use crate::gpu::Scene;

/// What is chosen: for each mesh of the scene, its triangles.
pub type Selection = HashMap<usize, BTreeSet<usize>>;

/// How many triangles are chosen.
pub fn count(sel: &Selection) -> usize {
    sel.values().map(BTreeSet::len).sum()
}

/// The triangles of mesh `part` that are connected to triangle `tri` by an edge or by a point, counting vertices at one spot as one (a
/// texture seam or a hard edge is stored as duplicate vertices, so the two sides of it are still one piece). Cut-away triangles don't
/// connect anything.
pub fn linked(scene: &Scene, part: usize, tri: usize) -> BTreeSet<usize> {
    let indices = scene.indices(part);
    let positions = scene.positions(part);
    let mut group: Vec<usize> = (0..positions.len()).collect();
    fn find(group: &mut [usize], mut v: usize) -> usize {
        while group[v] != v {
            group[v] = group[group[v]];
            v = group[v];
        }
        v
    }
    let join = |group: &mut Vec<usize>, a: usize, b: usize| {
        let (a, b) = (find(group, a), find(group, b));
        if a != b {
            group[a] = b;
        }
    };
    let mut at: HashMap<(i64, i64, i64), usize> = HashMap::new();
    for (v, p) in positions.iter().enumerate() {
        let key = ((p[0] * 1000.0).round() as i64, (p[1] * 1000.0).round() as i64, (p[2] * 1000.0).round() as i64);
        let head = *at.entry(key).or_insert(v);
        join(&mut group, v, head);
    }
    let alive = |t: usize| !scene.is_removed(part, t);
    for (_, c) in indices.chunks_exact(3).enumerate().filter(|(t, _)| alive(*t)) {
        join(&mut group, c[0] as usize, c[1] as usize);
        join(&mut group, c[1] as usize, c[2] as usize);
    }
    let Some(first) = indices.get(tri * 3).filter(|_| alive(tri)) else { return BTreeSet::new() };
    let piece = find(&mut group, *first as usize);
    indices.chunks_exact(3).enumerate().filter(|(t, c)| alive(*t) && find(&mut group, c[0] as usize) == piece).map(|(t, _)| t).collect()
}

/// The triangles of mesh `part` whose middle is inside the box `lo`..`hi` (in the picture's own units, as `project` gives them for a
/// point of the scene). With `front_only`, only those that face the viewer: `toward` points from the scene to the camera, and a triangle
/// faces it when its vertices' shading normals do.
pub fn in_box(scene: &Scene, part: usize, project: &dyn Fn([f32; 3]) -> [f32; 2], toward: [f32; 3], front_only: bool, lo: [f32; 2], hi: [f32; 2]) -> BTreeSet<usize> {
    let (positions, normals) = (scene.positions(part), scene.normals(part));
    let mut out = BTreeSet::new();
    for (t, c) in scene.indices(part).chunks_exact(3).enumerate() {
        if scene.is_removed(part, t) {
            continue;
        }
        let v = [c[0] as usize, c[1] as usize, c[2] as usize];
        let mid = [0, 1, 2].map(|k| (positions[v[0]][k] + positions[v[1]][k] + positions[v[2]][k]) / 3.0);
        let p = project(mid);
        if p[0] < lo[0] || p[0] > hi[0] || p[1] < lo[1] || p[1] > hi[1] {
            continue;
        }
        if front_only {
            let n = [0, 1, 2].map(|k| normals[v[0]][k] + normals[v[1]][k] + normals[v[2]][k]);
            if n[0] * toward[0] + n[1] * toward[1] + n[2] * toward[2] <= 0.0 {
                continue;
            }
        }
        out.insert(t);
    }
    out
}

/// Every triangle of mesh `part` that is still there.
pub fn all(scene: &Scene, part: usize) -> BTreeSet<usize> {
    (0..scene.triangle_count(part)).filter(|&t| !scene.is_removed(part, t)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use skyplug_core::nif::Mesh;
    use skyplug_core::render::Model;

    /// Two separate 2 x 2 grids of quads (8 triangles each) side by side, and a third piece that touches the first only through a
    /// duplicate vertex at the same spot.
    fn scene() -> Scene {
        let mut m = Mesh { name: "Cloth".into(), ..Mesh::default() };
        let add = |m: &mut Mesh, x0: f32| {
            let base = m.positions.len() as u16;
            for y in 0..=2 {
                for x in 0..=2 {
                    m.positions.push([x0 + x as f32, y as f32, 0.0]);
                    m.normals.push([0.0, 0.0, 1.0]);
                    m.uvs.push([0.0, 0.0]);
                }
            }
            for y in 0..2u16 {
                for x in 0..2u16 {
                    let a = base + y * 3 + x;
                    m.triangles.push([a, a + 1, a + 3]);
                    m.triangles.push([a + 1, a + 4, a + 3]);
                }
            }
        };
        add(&mut m, 0.0);
        add(&mut m, 10.0);
        add(&mut m, 2.0); // its left edge is on the first grid's right edge, as duplicate points
        Scene::from_model(&Model::from_meshes(vec![(m, None)]))
    }

    #[test]
    fn linked_is_the_connected_piece_and_seams_do_not_split_it() {
        let scene = scene();
        // The first grid (0..8) and the third (16..24) touch at duplicate points: one piece. The second (8..16) is alone.
        let piece = linked(&scene, 0, 3);
        assert_eq!(piece.iter().copied().collect::<Vec<_>>(), (0..8).chain(16..24).collect::<Vec<_>>());
        assert_eq!(linked(&scene, 0, 9).iter().copied().collect::<Vec<_>>(), (8..16).collect::<Vec<_>>());
        // A cut triangle is not part of any piece, and does not link what was on its two sides.
        scene.set_removed(0, &[9], true);
        assert!(!linked(&scene, 0, 10).contains(&9));
        assert!(linked(&scene, 0, 9).is_empty());
    }

    #[test]
    fn a_box_takes_the_triangles_whose_middle_is_in_it_and_front_only_leaves_the_back() {
        let scene = scene();
        let flat = |p: [f32; 3]| [p[0], p[1]];
        let got = in_box(&scene, 0, &flat, [0.0, 0.0, 1.0], true, [-0.5, -0.5], [2.0, 2.5]);
        assert_eq!(got.iter().copied().collect::<Vec<_>>(), (0..8).collect::<Vec<_>>());
        // From behind, nothing faces the viewer; through-selection takes them all.
        assert!(in_box(&scene, 0, &flat, [0.0, 0.0, -1.0], true, [-0.5, -0.5], [2.0, 2.5]).is_empty());
        assert_eq!(in_box(&scene, 0, &flat, [0.0, 0.0, -1.0], false, [-0.5, -0.5], [2.0, 2.5]).len(), 8);
        // A cut triangle can't be chosen.
        scene.set_removed(0, &[0], true);
        assert_eq!(in_box(&scene, 0, &flat, [0.0, 0.0, 1.0], true, [-0.5, -0.5], [2.0, 2.5]).len(), 7);
        assert_eq!(all(&scene, 0).len(), 23);
    }
}
