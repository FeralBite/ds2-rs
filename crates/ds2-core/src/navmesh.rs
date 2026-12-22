//! Triangle corridor search in map coordinates.
use ds2_formats::ngp::Ngp;
use glam::Vec3;
use rapier3d::{
    math::Vector,
    parry::{query::PointQuery, shape::Triangle},
};
use std::{cmp::Reverse, collections::BinaryHeap};
#[derive(Debug, Clone)]
pub struct NavMesh {
    data: Ngp,
    centers: Vec<Vec3>,
    walkable: Vec<bool>,
}
impl NavMesh {
    pub fn new(data: Ngp) -> Self {
        let mut centers = vec![];
        let mut walkable = vec![];
        for face in &data.faces {
            let [a, b, c] = face.vertices.map(|i| data.vertices[i]);
            centers.push((a + b + c) / 3.);
            let normal = (b - a).cross(c - a).normalize_or_zero();
            // All observed Majula terrain masks include the low three bits.
            walkable.push(
                face.flags & 7 == 7 && normal.y.abs() >= crate::MAX_SLOPE_CLIMB_ANGLE_RAD.cos(),
            );
        }
        Self {
            data,
            centers,
            walkable,
        }
    }
    pub fn triangles(&self) -> impl Iterator<Item = [Vec3; 3]> + '_ {
        self.data
            .faces
            .iter()
            .map(|f| f.vertices.map(|v| self.data.vertices[v]))
    }
    pub fn nearest(&self, p: Vec3) -> Option<(usize, Vec3)> {
        let mut best = None;
        let mut distance = 1.5f32.powi(2);
        for (i, points) in self.triangles().enumerate() {
            if !self.walkable[i] {
                continue;
            }
            let [a, b, c] = points;
            if p.distance_squared(p.clamp(a.min(b).min(c), a.max(b).max(c))) >= distance {
                continue;
            }
            let [a, b, c] = points.map(|q| Vector::from_array(q.to_array()));
            let q = Triangle::new(a, b, c)
                .project_local_point(Vector::from_array(p.to_array()), true)
                .point;
            let q = Vec3::from_array(q.to_array());
            let d = p.distance_squared(q);
            if d < distance {
                best = Some((i, q));
                distance = d;
            }
        }
        best
    }
    /// None denotes off-mesh endpoints. An empty corridor denotes disconnected terrain.
    pub fn path(&self, from: Vec3, to: Vec3) -> Option<Vec<Vec3>> {
        let (start, source) = self.nearest(from)?;
        let (goal, target) = self.nearest(to)?;
        if start == goal {
            return Some(vec![target]);
        }
        let mut cost = vec![f32::INFINITY; self.centers.len()];
        let mut parent = vec![None; cost.len()];
        let mut open = BinaryHeap::new();
        cost[start] = 0.;
        open.push(Reverse((0, 0, start)));
        while let Some(Reverse((_, _, i))) = open.pop() {
            if i == goal {
                let mut portals = vec![];
                let mut j = i;
                while j != start {
                    let (prev, edge) = parent[j]?;
                    portals.push(edge);
                    j = prev;
                }
                portals.reverse();
                return Some(smooth(source, target, &portals));
            }
            let f = &self.data.faces[i];
            for (k, &next) in f.neighbors.iter().enumerate() {
                let Some(j) = next else { continue };
                if !self.walkable[j] {
                    continue;
                }
                let edge = [f.vertices[k], f.vertices[(k + 1) % 3]].map(|v| self.data.vertices[v]);
                // NVG2 edges connect walkable polygons. A short edge need not
                // be a doorway (Majula rock faces 702–703 share just 0.61 m).
                if edge[0].distance_squared(edge[1]) <= f32::EPSILON {
                    continue;
                }
                let g = cost[i] + self.centers[i].distance(self.centers[j]);
                if g < cost[j] {
                    cost[j] = g;
                    parent[j] = Some((i, edge));
                    let h = self.centers[j].distance(self.centers[goal]);
                    // Nonnegative IEEE floats sort in unsigned bit order.
                    open.push(Reverse(((g + h).to_bits(), h.to_bits(), j)));
                }
            }
        }
        Some(vec![])
    }
}
// Relax each waypoint along its own portal, keeping every segment in its triangle.
fn smooth(start: Vec3, end: Vec3, edges: &[[Vec3; 2]]) -> Vec<Vec3> {
    let mut path = vec![start];
    path.extend(edges.iter().map(|[a, b]| (*a + *b) * 0.5));
    path.push(end);
    for _ in 0..5 {
        for (i, &[a, b]) in edges.iter().enumerate() {
            let len = |t| {
                let p = a.lerp(b, t);
                p.distance(path[i]) + p.distance(path[i + 2])
            };
            let margin = (0.30 / a.distance(b)).min(0.5);
            let (mut l, mut r) = (margin, 1. - margin);
            for _ in 0..12 {
                let x = (2. * l + r) / 3.;
                let y = (l + 2. * r) / 3.;
                if len(x) < len(y) { r = y } else { l = x }
            }
            path[i + 1] = a.lerp(b, (l + r) * 0.5);
        }
    }
    path.remove(0);
    path
}

#[test]
fn routes_around_missing_cell() {
    use ds2_formats::ngp::Face;
    let mut data = Ngp::default();
    for z in 0..3 {
        for x in 0..4 {
            data.vertices.push(Vec3::new(x as f32, 0., z as f32));
        }
    }
    for i in [0, 2, 4, 5, 6] {
        for vertices in [[i, i + 1, i + 4], [i + 1, i + 5, i + 4]] {
            data.faces.push(Face {
                vertices,
                neighbors: [None; 3],
                flags: 7,
            });
        }
    }
    for i in 0..data.faces.len() {
        let v = data.faces[i].vertices;
        for k in 0..3 {
            data.faces[i].neighbors[k] = data.faces.iter().enumerate().position(|(j, f)| {
                j != i && f.vertices.contains(&v[k]) && f.vertices.contains(&v[(k + 1) % 3])
            });
        }
    }
    let a = Vec3::new(0.5, 0., 0.3);
    let b = a + 2. * Vec3::X;
    let route = NavMesh::new(data.clone()).path(a, b).unwrap();
    assert!(route.iter().any(|p| p.z > 1.));
    assert!(route.last().unwrap().abs_diff_eq(b, 1e-5));
    data.faces[6].flags = 0;
    assert!(NavMesh::new(data).path(a, b).unwrap().is_empty());
}

#[test]
fn uphill_route_crosses_short_shared_edge_at_midpoint() {
    use ds2_formats::ngp::Face;
    let nav = NavMesh::new(Ngp {
        vertices: vec![
            Vec3::new(-0.25, 0., 0.),
            Vec3::new(0.25, 0., 0.),
            Vec3::new(0., 0., -1.),
            Vec3::new(0., 1.5, 1.),
        ],
        faces: vec![
            Face {
                vertices: [0, 1, 2],
                neighbors: [Some(1), None, None],
                flags: 7,
            },
            Face {
                vertices: [1, 0, 3],
                neighbors: [Some(0), None, None],
                flags: 7,
            },
        ],
    });
    let path = nav.path(-Vec3::Z, Vec3::new(0., 1.5, 1.)).unwrap();
    assert_eq!(path.len(), 2);
    assert_eq!(path[0], Vec3::ZERO);
}
