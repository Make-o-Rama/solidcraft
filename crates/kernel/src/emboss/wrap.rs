//! Wrapping profiles round a cylindrical wall as a sticker is: each sketch length along the wall
//! keeps its length on it, the profiles may run round the whole wall, past its seams and over
//! every face the wall is stored as (a revolved wall is often split along its height), and a
//! profile laid onto itself once round (a seamless band's repeat) is taken once.
//!
//! The profiles are not cut into the body's own faces. They are wrapped exactly ([`super`]'s
//! complete-wall wrap) round a sleeve of the wall's axis built for them, with its seam in a gap
//! between them, and the sleeve's pockets are the tool: the body less the tool is the deboss, the
//! body and the tool in common is the inlay that fills it again exactly, and the body with the
//! tool is the emboss. So a wall of any faces takes the profiles, and the inlay fits its pocket
//! with no gap, whatever the body is made of round it.

use super::{emboss_impl, on_wall, record, refuse, wall_frame};
use crate::body::Body;
use crate::offset::{Surf, surf_of};
use crate::{BoolOp, KernelError, Result, guard};
use solidcore_record::brep::Curve;
use solidcore_record::{Loop2, Plane, Region2, Seg2, Vec2, Vec3};
use solidcraft_geom::ArcMap;
use solidcraft_geom::prelude::*;
use std::f64::consts::{FRAC_PI_2, TAU};

/// The most profiles one wrap takes; more are wrapped in batches of this size.
const BATCH: usize = 64;
/// The most profiles a wrapped emboss takes in all.
const MAX_PROFILES: usize = 4096;

/// What a wrapped emboss or deboss makes: the body, and for a deboss asked to fill its pockets,
/// the inlay that fills them (one body, possibly of several lumps).
pub struct Wrapped {
    pub body: Body,
    pub fill: Option<Body>,
}

/// Emboss (`depth > 0`) or deboss (`depth < 0`) `regions` of the sketch on `plane` round the
/// cylindrical face `face` of `body`, wrapped as a sticker: the sketch must touch the wall (a
/// plane tangent to it), and each length along it keeps its length on the wall. `wrap_width`,
/// when given, is the sketch width that goes once round: the profiles are scaled evenly (shapes
/// kept) so that it does, about the point on the line the sketch touches the wall along at the
/// height of the sketch's origin. `fill` asks a deboss for
/// the inlay that fills its pockets exactly, flush with the wall.
pub fn wrap_emboss(body: &Body, face: usize, plane: &Plane, regions: &[Region2], depth: f64, wrap_width: Option<f64>, fill: bool) -> Result<Wrapped> {
    body.require_brep("wrapped emboss")?;
    if !depth.is_finite() || depth.abs() < 1e-6 || depth.abs() > 1e6 || regions.is_empty() || regions.len() > MAX_PROFILES {
        return Err(refuse("needs finite nonzero depth and 1..4096 profiles"));
    }
    if wrap_width.is_some_and(|w| !(w.is_finite() && w > 1e-6 && w < 1e7)) {
        return Err(refuse("the wrap width must be a positive length"));
    }
    if Plane::new(plane.origin, plane.x, plane.y).is_none() || !plane.origin.is_finite() || plane.origin.len() > 1e9 {
        return Err(refuse("invalid sketch frame"));
    }
    guard("wrapped emboss", || {
        let rec = record(body)?;
        if face >= rec.faces.len() {
            return Err(refuse("selected face"));
        }
        let Some(Surf::Cylinder { o, a, r, convex }) = surf_of(&rec, face) else {
            return Err(refuse("wrapping needs a cylindrical face"));
        };
        if !convex {
            return Err(refuse("wrapping round a bore is not supported yet: pick an outside wall"));
        }
        let wall = Wall::of(o, a, r, plane, body.size())?;
        let open = without_hole_fillers(regions, wall.tol);
        let unrolled = wall.unroll(plane, &open, wrap_width)?;
        let groups = lay_round(unrolled, wall.turn(), wall.tol)?;
        let over = (depth.abs() * 0.1).clamp(0.05, 0.5);
        let mut tools = Vec::new();
        for laid in &groups {
            tools.extend(wall.tools(laid, depth, over)?);
        }
        apply(body, tools, depth, fill)
    })
}

/// `regions` less each that fills another's hole exactly: a sketch's closed loops make both a
/// letter's ring and the disc inside it, and the counter stays open, as a drawing's fill keeps
/// it. A profile that is no hole's filler is kept.
fn without_hole_fillers(regions: &[Region2], tol: f64) -> Vec<Region2> {
    let near = |a: f64, b: f64| (a - b).abs() <= 1e-6 * (1.0 + a.abs().max(b.abs())) + tol;
    let holes: Vec<(f64, Vec2)> = regions.iter().flat_map(|r| &r.holes).map(|h| (h.signed_area().abs(), h.centroid())).collect();
    regions
        .iter()
        .filter(|r| {
            let (area, c) = (r.outer.signed_area().abs(), r.outer.centroid());
            !(r.holes.is_empty() && holes.iter().any(|(ha, hc)| near(area, *ha) && near(c.x, hc.x) && near(c.y, hc.y)))
        })
        .cloned()
        .collect()
}

/// The wall the profiles go round: its axis, radius, and the frame the sketch touches it in.
struct Wall {
    o: Vec3,
    a: Vec3,
    r: f64,
    /// From the axis to where the sketch touches the wall.
    radial: Vec3,
    /// Round the wall there, the way the unrolled profiles' x runs.
    tangent: Vec3,
    tol: f64,
}

/// Profiles unrolled onto the wall, x the length round it from where the sketch touches it and y
/// the height along the axis, that one sleeve takes: none of them crosses its seam.
struct Laid {
    regions: Vec<Region2>,
    /// The length round the wall (from the touch point) of a gap between the profiles: where the
    /// sleeve's seam goes.
    seam: f64,
}

impl Wall {
    fn of(o: Vec3, a: Vec3, r: f64, plane: &Plane, size: f64) -> Result<Wall> {
        // A sketch plane offset by its rounded radius touches the wall within a few microns: the
        // plane counts as tangent within a hundred-thousandth of the body's size.
        let touch = (size * 1e-5).max(1e-5);
        let (radial, tangent) = wall_frame(plane.normal(), plane.origin - o, a, r, true, touch)
            .ok_or_else(|| refuse("the sketch must touch the cylindrical wall (a plane tangent to it)"))?;
        // The plane must face out of the wall, as a sticker does.
        if radial.dot(plane.normal()).abs() < 1.0 - 1e-6 {
            return Err(refuse("the sketch must touch the cylindrical wall (a plane tangent to it)"));
        }
        Ok(Wall { o, a, r, radial, tangent, tol: (size * 1e-8).max(1e-8) })
    }

    /// Once round the wall.
    fn turn(&self) -> f64 {
        TAU * self.r
    }

    /// The profiles unrolled onto the wall, scaled first so `wrap_width` goes once round.
    fn unroll(&self, plane: &Plane, regions: &[Region2], wrap_width: Option<f64>) -> Result<Vec<Region2>> {
        let s0 = (plane.origin - self.o).dot(self.tangent);
        let z0 = (plane.origin - self.o).dot(self.a);
        // The even scale keeps the sketch's origin's height and the line the sketch touches the
        // wall along where they are: layers drawn on one sketch frame scale alike.
        let touch = Vec2::new(plane.to_local(self.o + self.radial * self.r).x, 0.0);
        let k = wrap_width.map_or(1.0, |w| self.turn() / w);
        let scaled = |s: &Seg2| s.mapped(|p| touch + (p - touch) * k, ArcMap { angle: 0.0, mirrored: false, scale: k });
        let mut count = 0usize;
        regions
            .iter()
            .map(|reg| {
                let mut each = |lp: &Loop2| -> Result<Loop2> {
                    count = count.saturating_add(lp.segs.len());
                    if count > 65_536 {
                        return Err(refuse("profile geometry budget"));
                    }
                    let segs = lp
                        .segs
                        .iter()
                        .map(|s| {
                            s.check(1e7).map_err(|e| refuse(&format!("profile geometry: {e}")))?;
                            on_wall(&scaled(s), plane, s0, z0, self.tangent, self.a).ok_or_else(|| refuse("the sketch must lie flat on the wall"))
                        })
                        .collect::<Result<Vec<_>>>()?;
                    Ok(Loop2 { segs })
                };
                Ok(Region2 { outer: each(&reg.outer)?, holes: reg.holes.iter().map(&mut each).collect::<Result<_>>()? })
            })
            .collect()
    }

    /// The tools for `laid`: each batch's pockets, wrapped round a sleeve of this wall's axis and
    /// taken out of it. A pocket reaches from the bottom radius to the top: for a deboss from
    /// `depth` under the wall to `over` past it, for an emboss from `over` under it to `depth` past.
    fn tools(&self, laid: &Laid, depth: f64, over: f64) -> Result<Vec<Body>> {
        let (top, bottom) = if depth < 0.0 { (self.r + over, self.r + depth) } else { (self.r + depth, self.r - over) };
        if bottom <= self.tol * 100.0 {
            return Err(refuse("the depth reaches the cylinder's axis"));
        }
        let (h_lo, h_hi) = heights(&laid.regions);
        let margin = (top - bottom) + 1.0;
        let sleeve = self.sleeve(laid.seam, top, bottom, h_lo - margin, h_hi + margin)?;
        // The pockets are wrapped round the sleeve's outside, of radius `top`: an angle round the
        // wall is a length `top / r` times as long there.
        let k = top / self.r;
        // Where the profiles are centred: half a turn from the seam.
        let middle = laid.seam + 0.5 * self.turn();
        let up = if self.tangent.dot(self.a.cross(self.radial)) >= 0.0 { 1.0 } else { -1.0 };
        let to_sleeve = |p: Vec2| Vec2::new((p.x - middle) * k, p.y * up);
        let regions: Vec<Region2> = laid.regions.iter().map(|reg| map_region(reg, &to_sleeve)).collect();
        // The sketch the sleeve takes: tangent to it half a turn from its seam, its x round the
        // sleeve the way the profiles run and its normal out of the wall.
        let phi = middle / self.r;
        let (radial, tangent) = (self.radial * phi.cos() + self.tangent * phi.sin(), self.tangent * phi.cos() - self.radial * phi.sin());
        let wrap_plane = Plane::new(self.o + radial * top, tangent, self.a * up).ok_or_else(|| refuse("wrap frame"))?;
        let mut tools = Vec::new();
        for batch in regions.chunks(BATCH) {
            match self.pockets(&sleeve, &wrap_plane, batch, top - bottom) {
                Ok(tool) => tools.push(tool),
                // Profiles that overlap or touch once wrapped (a band's repeat beside its
                // original, letters of two layers) are wrapped one by one and joined as tools.
                Err(_) if batch.len() > 1 => {
                    for one in batch {
                        tools.push(self.pockets(&sleeve, &wrap_plane, std::slice::from_ref(one), top - bottom)?);
                    }
                }
                Err(e) => return Err(e),
            }
        }
        Ok(tools)
    }

    /// The pockets `regions` (on `plane`, tangent to the sleeve) sink `depth` into the sleeve: the
    /// sleeve less its deboss.
    fn pockets(&self, sleeve: &Body, plane: &Plane, regions: &[Region2], depth: f64) -> Result<Body> {
        let sunk = emboss_impl(sleeve, None, plane, regions, -depth, false)?.body()?;
        crate::boolean(sleeve, &sunk, BoolOp::Cut)?.ok_or_else(|| refuse("a profile made no pocket"))
    }

    /// A sleeve of the wall's axis from radius `bottom` (and a little more under it) to `top`,
    /// from height `lo` to `hi`, its seam at `seam` round the wall from the touch point.
    fn sleeve(&self, seam: f64, top: f64, bottom: f64, lo: f64, hi: f64) -> Result<Body> {
        let theta = seam / self.r;
        let d = self.radial * theta.cos() + self.tangent * theta.sin();
        let e = self.a.cross(d);
        // `cylinder` puts the seam at its angle from the frame's x: turn the frame back by it.
        let s = crate::build::SEAM_ANGLE;
        let frame = Plane::new(self.o, d * s.cos() - e * s.sin(), d * s.sin() + e * s.cos()).ok_or_else(|| refuse("sleeve frame"))?;
        let cylinder = |radius: f64| {
            let region = Region2 { outer: Loop2::circle_from(Vec2::ZERO, radius, s), holes: Vec::new() };
            crate::smlib_sweeps::cylinder(&frame, radius, lo, hi, &region)
        };
        let inner = bottom - (0.25 * (top - bottom)).max(0.5);
        let outer = cylinder(top)?;
        let sleeve =
            if inner > self.tol * 100.0 { crate::boolean(&outer, &cylinder(inner)?, BoolOp::Cut)?.ok_or_else(|| refuse("sleeve"))? } else { outer };
        self.check_seam(&sleeve, top, seam)?;
        Ok(sleeve)
    }

    /// The sleeve's outside seam lies where it was put: the wrap keeps the profiles clear of it.
    fn check_seam(&self, sleeve: &Body, top: f64, seam: f64) -> Result<()> {
        let rec = record(sleeve)?;
        let found = rec.edges.iter().find_map(|e| {
            let Curve::Line { start, end } = &e.curve else { return None };
            let (p, q) = (Vec3::from(*start), Vec3::from(*end));
            let along = (q - p).normalized()?;
            let w = p - self.o - self.a * (p - self.o).dot(self.a);
            (along.dot(self.a).abs() > 1.0 - 1e-9 && (w.len() - top).abs() < 1e-6 * (1.0 + top)).then_some(w)
        });
        let w = found.ok_or_else(|| refuse("sleeve seam"))?;
        let at = w.dot(self.tangent).atan2(w.dot(self.radial));
        let off = (at - seam / self.r).rem_euclid(TAU);
        if off.min(TAU - off) > 1e-6 {
            return Err(KernelError::Failed("wrapped emboss: the sleeve's seam is not where it was put".into()));
        }
        Ok(())
    }
}

/// The lowest and highest heights of `regions`.
fn heights(regions: &[Region2]) -> (f64, f64) {
    regions
        .iter()
        .flat_map(|r| r.loops())
        .flat_map(|l| &l.segs)
        .map(Seg2::bounds)
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), b| (lo.min(b.min.y), hi.max(b.max.y)))
}

/// Each profile moved by whole turns to lie once round the wall, those laid onto another once
/// round left out, and the rest grouped so each group has a seam no profile of it crosses: the
/// widest gap between them when there is one, else (diagonal stripes round the whole wall) as few
/// groups as a greedy choice of seams gives. A profile wider than a turn is refused.
fn lay_round(regions: Vec<Region2>, turn: f64, tol: f64) -> Result<Vec<Laid>> {
    let near = (turn * 1e-7).max(tol * 10.0);
    let mut kept: Vec<(Region2, f64, f64, Vec2, f64)> = Vec::new();
    for reg in regions {
        let c = reg.centroid();
        let shift = -(c.x / turn).round() * turn;
        let reg = translate(&reg, Vec2::new(shift, 0.0));
        let (lo, hi) = x_span(&reg);
        if hi - lo >= turn - near * 1000.0 {
            return Err(refuse("a profile is wider than once round the wall"));
        }
        let (c, area) = (reg.centroid(), reg.area());
        // The same profile once round (a seamless band repeats its first piece past its end).
        let repeat = kept.iter().any(|(_, klo, khi, kc, karea)| {
            let wrapped = |d: f64| d - (d / turn).round() * turn;
            wrapped(c.x - kc.x).abs() < near * 100.0
                && (c.y - kc.y).abs() < near * 100.0
                && (area - karea).abs() < near * 100.0 * (1.0 + area.abs())
                && ((hi - lo) - (khi - klo)).abs() < near * 100.0
        });
        if !repeat {
            kept.push((reg, lo, hi, c, area));
        }
    }
    // Profiles that overlap or touch once round the wall are one profile: a tool each would
    // meet the other along shared walls.
    let kept = merge_overlapping(kept, turn, near)?;
    // Each profile's span round the wall, from where it starts in the first turn.
    let spans: Vec<(f64, f64)> = kept.iter().map(|(_, lo, hi, ..)| (lo.rem_euclid(turn), hi - lo)).collect();
    let clear = |seam: f64, (start, width): (f64, f64)| {
        let from = (seam - start).rem_euclid(turn);
        from > width + near * 100.0 && from < turn - near * 100.0
    };
    let mut left: Vec<usize> = (0..kept.len()).collect();
    let mut seams: Vec<(f64, Vec<usize>)> = Vec::new();
    while !left.is_empty() {
        if seams.len() >= 64 {
            return Err(refuse("the profiles cross each other round the wall too often to lay out"));
        }
        // A seam in the middle of the widest gap, else just past a profile's end where the most
        // profiles are clear of it.
        let gap = widest_gap(left.iter().filter_map(|i| spans.get(*i).copied()), turn);
        let candidates: Vec<f64> = match gap {
            Some((lo, hi)) if hi - lo > near * 1000.0 => vec![0.5 * (lo + hi)],
            _ => left.iter().filter_map(|i| spans.get(*i)).map(|(start, width)| start + width + (near * 1000.0).min(0.5)).collect(),
        };
        let best = candidates
            .into_iter()
            .map(|seam| (seam, left.iter().copied().filter(|i| spans.get(*i).is_some_and(|sp| clear(seam, *sp))).collect::<Vec<_>>()))
            .max_by_key(|(_, taken)| taken.len())
            .filter(|(_, taken)| !taken.is_empty())
            .ok_or_else(|| refuse("a profile is wider than once round the wall"))?;
        left.retain(|i| !best.1.contains(i));
        seams.push(best);
    }
    let mut kept: Vec<Option<(Region2, f64)>> = kept.into_iter().map(|(reg, lo, ..)| Some((reg, lo))).collect();
    Ok(seams
        .into_iter()
        .map(|(seam, members)| {
            // Every profile of the group within the turn that starts at its seam.
            let regions = members
                .iter()
                .filter_map(|i| kept.get_mut(*i).and_then(Option::take))
                .map(|(reg, lo)| {
                    let shift = -((lo - seam) / turn).floor() * turn;
                    if shift == 0.0 { reg } else { translate(&reg, Vec2::new(shift, 0.0)) }
                })
                .collect();
            Laid { regions, seam }
        })
        .collect())
}

/// A profile on the wall with its span round it, its centroid and its area.
type Placed = (Region2, f64, f64, Vec2, f64);

/// `kept` (within half a turn of the touch point) with those that overlap or touch, here or once
/// round, joined exactly into one: the planar union of each such group, its members where they
/// meet, of which the pieces centred within half a turn of the touch point are kept. Profiles
/// clear of every other are kept as they are.
fn merge_overlapping(kept: Vec<Placed>, turn: f64, near: f64) -> Result<Vec<Placed>> {
    let pad = near * 1000.0;
    // Each profile here and, near either end of the turn, once round.
    let mut items: Vec<(usize, f64, Vec2, Vec2)> = Vec::new();
    for (i, (reg, lo, hi, ..)) in kept.iter().enumerate() {
        let (ylo, yhi) = heights(std::slice::from_ref(reg));
        for shift in [0.0, turn, -turn] {
            let (a, b) = (lo + shift, hi + shift);
            if shift == 0.0 || (a < 0.5 * turn + pad && b > -0.5 * turn - pad) {
                items.push((i, shift, Vec2::new(a - pad, ylo - pad), Vec2::new(b + pad, yhi + pad)));
            }
        }
    }
    // Groups of items whose boxes meet (union-find).
    let mut parent: Vec<usize> = (0..items.len()).collect();
    let root = |parent: &[usize], mut i: usize| {
        for _ in 0..parent.len() {
            match parent.get(i) {
                Some(&p) if p != i => i = p,
                _ => break,
            }
        }
        i
    };
    for (i, (ri, _, lo_i, hi_i)) in items.iter().enumerate() {
        for (j, (rj, _, lo_j, hi_j)) in items.iter().enumerate().skip(i + 1) {
            if ri != rj && lo_i.x <= hi_j.x && lo_j.x <= hi_i.x && lo_i.y <= hi_j.y && lo_j.y <= hi_i.y {
                let (a, b) = (root(&parent, i), root(&parent, j));
                if a != b
                    && let Some(slot) = parent.get_mut(a)
                {
                    *slot = b;
                }
            }
        }
    }
    let mut groups: std::collections::BTreeMap<usize, Vec<usize>> = std::collections::BTreeMap::new();
    for i in 0..items.len() {
        groups.entry(root(&parent, i)).or_default().push(i);
    }
    let mut merged = vec![false; kept.len()];
    let mut joined: Vec<Placed> = Vec::new();
    for members in groups.values() {
        let profiles: std::collections::BTreeSet<usize> = members.iter().filter_map(|m| items.get(*m).map(|it| it.0)).collect();
        if profiles.len() < 2 {
            continue;
        }
        let mut union: Vec<Region2> = Vec::new();
        for (i, shift, ..) in members.iter().filter_map(|m| items.get(*m)) {
            let Some((reg, ..)) = kept.get(*i) else { continue };
            let placed = if *shift == 0.0 { reg.clone() } else { translate(reg, Vec2::new(*shift, 0.0)) };
            union = if union.is_empty() {
                vec![placed]
            } else {
                crate::prism::planar_regions_boolean(&union, std::slice::from_ref(&placed), BoolOp::Union, 1e-6)?
            };
        }
        for i in &profiles {
            if let Some(slot) = merged.get_mut(*i) {
                *slot = true;
            }
        }
        for reg in union {
            let c = reg.centroid();
            // A piece centred once round is the same piece another group (its members' copies)
            // gives centred here: it is kept from there.
            let area = reg.area();
            let seen = joined.iter().any(|(_, _, _, jc, ja)| {
                (jc.x - c.x).abs() < near * 100.0 && (jc.y - c.y).abs() < near * 100.0 && (ja - area).abs() < near * 100.0 * (1.0 + area.abs())
            });
            if c.x >= -0.5 * turn && c.x < 0.5 * turn && !seen {
                let (lo, hi) = x_span(&reg);
                joined.push((reg, lo, hi, c, area));
            }
        }
    }
    joined.extend(kept.into_iter().zip(merged).filter(|(_, m)| !m).map(|(k, _)| k));
    Ok(joined)
}

/// The widest gap round a turn between spans (start in the first turn, width): its ends, the
/// first possibly negative. `None` when the spans cover the whole turn.
fn widest_gap(spans: impl Iterator<Item = (f64, f64)>, turn: f64) -> Option<(f64, f64)> {
    let mut spans: Vec<(f64, f64)> = spans.map(|(start, width)| (start, start + width)).collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut reach = spans.iter().map(|s| s.1).fold(f64::NEG_INFINITY, f64::max) - turn;
    let mut best: Option<(f64, f64)> = None;
    for (lo, hi) in &spans {
        if *lo > reach && best.is_none_or(|(a, b)| lo - reach > b - a) {
            best = Some((reach, *lo));
        }
        reach = reach.max(*hi);
    }
    best
}

fn x_span(reg: &Region2) -> (f64, f64) {
    reg.loops().flat_map(|l| &l.segs).map(Seg2::bounds).fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), b| (lo.min(b.min.x), hi.max(b.max.x)))
}

fn translate(reg: &Region2, by: Vec2) -> Region2 {
    let mv = |l: &Loop2| Loop2 { segs: l.segs.iter().map(|s| s.mapped(|p| p + by, ArcMap { angle: 0.0, mirrored: false, scale: 1.0 })).collect() };
    Region2 { outer: mv(&reg.outer), holes: reg.holes.iter().map(mv).collect() }
}

/// `reg` under the affine map `f` (an uneven scale and a move): exact, each arc first becoming
/// the conics of its circle, which the map takes to the ellipse it is drawn as.
fn map_region(reg: &Region2, f: &impl Fn(Vec2) -> Vec2) -> Region2 {
    let map_loop = |l: &Loop2| Loop2 {
        segs: l
            .segs
            .iter()
            .flat_map(|s| match *s {
                Seg2::Arc { center, radius, start, sweep } => arc_conics(center, radius, start, sweep),
                _ => vec![*s],
            })
            .map(|s| s.map_controls(f))
            .collect(),
    };
    Region2 { outer: map_loop(&reg.outer), holes: reg.holes.iter().map(map_loop).collect() }
}

/// An arc as rational quadratic pieces of at most a quarter turn each: exact.
fn arc_conics(center: Vec2, radius: f64, start: f64, sweep: f64) -> Vec<Seg2> {
    let pieces = ((sweep.abs() / FRAC_PI_2).ceil() as usize).clamp(1, 8);
    let step = sweep / pieces as f64;
    let at = |t: f64| center + Vec2::new(t.cos(), t.sin()) * radius;
    (0..pieces)
        .map(|i| {
            let t0 = start + step * i as f64;
            let half = 0.5 * step;
            let mid = t0 + half;
            Seg2::Conic { a: at(t0), apex: center + Vec2::new(mid.cos(), mid.sin()) * (radius / half.cos()), b: at(t0 + step), w: half.cos().abs() }
        })
        .collect()
}

/// The body with the tools applied: joined for an emboss, cut for a deboss, with the inlay that
/// fills a deboss's pockets when asked. The inlay is what the body and the tools have in common,
/// so it fits the pockets exactly.
fn apply(body: &Body, tools: Vec<Body>, depth: f64, fill: bool) -> Result<Wrapped> {
    if tools.is_empty() {
        return Err(refuse("the profile does not meet the selected face"));
    }
    let tool = match crate::ops::join_pieces(tools.clone()) {
        Ok(Some(tool)) => vec![tool],
        _ => tools,
    };
    let op = if depth > 0.0 { BoolOp::Union } else { BoolOp::Cut };
    let mut current = body.clone();
    let mut inlay: Vec<Body> = Vec::new();
    for piece in &tool {
        if fill
            && depth < 0.0
            && let Some(common) = crate::boolean(&current, piece, BoolOp::Intersect)?
        {
            inlay.push(common);
        }
        current = crate::boolean(&current, piece, op)
            .map_err(|e| KernelError::Failed(format!("wrapped emboss: a profile could not be applied to the wall: {e}")))?
            .ok_or_else(|| refuse("a profile would leave nothing of the body"))?;
    }
    if (current.volume_at(1e-6).unwrap_or(0.0) - body.volume_at(1e-6).unwrap_or(0.0)).abs() <= 1e-9 * (1.0 + body.size().powi(3)) {
        return Err(refuse("the profiles do not meet the wall"));
    }
    let fill = if fill && depth < 0.0 {
        let joined = crate::ops::join_pieces(inlay)?.ok_or_else(|| refuse("the profiles do not meet the wall: nothing to fill"))?;
        Some(joined)
    } else {
        None
    };
    Ok(Wrapped { body: current, fill })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    fn volume(b: &Body) -> f64 {
        crate::measure(b).map(|m| m.volume).unwrap_or(f64::NAN)
    }
    /// A tube about z from radius 6 to 10, 20 tall, revolved from a section whose outside line has
    /// a corner at half height: its outside wall is two faces, one above the other.
    fn split_tube() -> Body {
        let section = Region2 {
            outer: Loop2::polygon(&[Vec2::new(6., 0.), Vec2::new(10., 0.), Vec2::new(10., 10.), Vec2::new(10., 20.), Vec2::new(6., 20.)]),
            holes: vec![],
        };
        let side = Plane::new(Vec3::ZERO, Vec3::X, Vec3::Z).unwrap();
        crate::revolve(&side, &[section], Vec2::ZERO, Vec2::new(0., 1.), TAU).unwrap().remove(0)
    }
    /// A face of the outside wall.
    fn outside(b: &Body) -> usize {
        let rec = record(b).unwrap();
        (0..rec.faces.len()).find(|f| matches!(surf_of(&rec, *f), Some(Surf::Cylinder { r, convex: true, .. }) if (r - 10.).abs() < 1e-9)).unwrap()
    }
    /// The sketch tangent to the outside wall at +y, its x running towards -x, its y up.
    fn plane() -> Plane {
        Plane::new(Vec3::Y * 10., -Vec3::X, Vec3::Z).unwrap()
    }
    fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> Region2 {
        Region2 { outer: Loop2::polygon(&[Vec2::new(x0, y0), Vec2::new(x1, y0), Vec2::new(x1, y1), Vec2::new(x0, y1)]), holes: vec![] }
    }
    /// The volume a profile of `area`, wrapped, sinks `d` into a wall of radius `r`: its area
    /// scaled down to the mean radius of the pocket.
    fn sunk(area: f64, r: f64, d: f64) -> f64 {
        area * d * (r - 0.5 * d) / r
    }

    /// A deboss across both faces of a split wall takes exactly what its inlay fills, and the
    /// volume of the profile wrapped (lengths kept on the wall).
    #[test]
    fn a_deboss_over_two_wall_faces_is_filled_exactly() {
        let tube = split_tube();
        let region = rect(-3., 4., 3., 16.);
        let w = wrap_emboss(&tube, outside(&tube), &plane(), &[region], -1., None, true).unwrap();
        let (before, after) = (volume(&tube), volume(&w.body));
        let fill = volume(w.fill.as_ref().unwrap());
        assert!((before - after - fill).abs() < 1e-6 * before, "{before} {after} {fill}");
        assert!((fill - sunk(72., 10., 1.)).abs() < 1e-4 * fill, "{fill}");
        // A raised wrap adds the same volume outward.
        let up = wrap_emboss(&tube, outside(&tube), &plane(), &[rect(-3., 4., 3., 16.)], 1., None, false).unwrap();
        let added = volume(&up.body) - before;
        assert!((added - 72. * (10.5 / 10.)).abs() < 1e-4 * added, "{added}");
        assert!(up.fill.is_none());
    }

    /// A seamless band's repeat once round lies on its first piece and is taken once; a profile
    /// past the seam on the far side of the wall is laid round to it.
    #[test]
    fn a_repeat_once_round_is_taken_once() {
        let tube = split_tube();
        let turn = TAU * 10.;
        let one = rect(-3., 4., 3., 16.);
        let repeat = rect(-3. + turn, 4., 3. + turn, 16.);
        let w = wrap_emboss(&tube, outside(&tube), &plane(), &[one, repeat], -1., None, true).unwrap();
        let fill = volume(w.fill.as_ref().unwrap());
        assert!((fill - sunk(72., 10., 1.)).abs() < 1e-4 * fill, "{fill}");
        // Half a turn on, round the back: across the line opposite the touch point.
        let back = rect(PI * 10. - 3., 4., PI * 10. + 3., 16.);
        let w = wrap_emboss(&tube, outside(&tube), &plane(), &[back], -1., None, true).unwrap();
        assert!((volume(w.fill.as_ref().unwrap()) - fill).abs() < 1e-4 * fill);
    }

    /// Slanted stripes whose spans together go right round the wall leave no line along it clear
    /// of them all: they are wrapped in groups, each clear of its own seam, and all of them sink.
    #[test]
    fn stripes_right_round_the_wall_are_wrapped() {
        let tube = split_tube();
        let turn = TAU * 10.;
        let stripes: Vec<Region2> = (0..4)
            .map(|i| {
                let x = f64::from(i) * turn / 4. - 20.;
                Region2 {
                    outer: Loop2::polygon(&[Vec2::new(x, 2.), Vec2::new(x + 6., 2.), Vec2::new(x + 26., 18.), Vec2::new(x + 20., 18.)]),
                    holes: vec![],
                }
            })
            .collect();
        let w = wrap_emboss(&tube, outside(&tube), &plane(), &stripes, -1., None, true).unwrap();
        let fill = volume(w.fill.as_ref().unwrap());
        assert!((fill - 4. * sunk(96., 10., 1.)).abs() < 1e-4 * fill, "{fill}");
        assert!((volume(&tube) - volume(&w.body) - fill).abs() < 1e-6 * volume(&tube));
    }

    /// Profiles that overlap are sunk as their union, once; a disc that fills another profile's
    /// hole (a letter's counter, which a sketch gives as a profile too) leaves the hole open.
    #[test]
    fn overlaps_join_and_counters_stay_open() {
        let tube = split_tube();
        let w = wrap_emboss(&tube, outside(&tube), &plane(), &[rect(-4., 4., 2., 12.), rect(-2., 8., 4., 16.)], -1., None, true).unwrap();
        let fill = volume(w.fill.as_ref().unwrap());
        assert!((fill - sunk(48. + 48. - 16., 10., 1.)).abs() < 1e-4 * fill, "{fill}");
        let ring = Region2 { outer: rect(-4., 4., 4., 16.).outer, holes: vec![rect(-2., 6., 2., 14.).outer.reversed()] };
        let counter = rect(-2., 6., 2., 14.);
        let w = wrap_emboss(&tube, outside(&tube), &plane(), &[ring, counter], -1., None, true).unwrap();
        let fill = volume(w.fill.as_ref().unwrap());
        assert!((fill - sunk(96. - 32., 10., 1.)).abs() < 1e-4 * fill, "{fill}");
    }

    /// The wrap width scales the profiles evenly so it goes once round.
    #[test]
    fn a_wrap_width_scales_evenly() {
        let tube = split_tube();
        let turn = TAU * 10.;
        // Drawn at half size: a width of half a turn goes once round, doubling the square.
        let w = wrap_emboss(&tube, outside(&tube), &plane(), &[rect(-2., 2., 2., 6.)], -1., Some(0.5 * turn), true).unwrap();
        let fill = volume(w.fill.as_ref().unwrap());
        assert!((fill - sunk(64., 10., 1.)).abs() < 1e-4 * fill, "{fill}");
    }

    /// Refusals: a sketch off the wall, a bore, a depth to the axis, a profile wider than a turn.
    #[test]
    fn refusals_say_what_is_wrong() {
        let tube = split_tube();
        let face = outside(&tube);
        let off = Plane::new(Vec3::Y * 12., -Vec3::X, Vec3::Z).unwrap();
        let region = rect(-3., 4., 3., 16.);
        let err = |r: Result<Wrapped>| r.err().map(|e| e.to_string()).unwrap_or_default();
        assert!(err(wrap_emboss(&tube, face, &off, std::slice::from_ref(&region), -1., None, true)).contains("touch"));
        let rec = record(&tube).unwrap();
        let bore = (0..rec.faces.len()).find(|f| matches!(surf_of(&rec, *f), Some(Surf::Cylinder { convex: false, .. }))).unwrap();
        assert!(err(wrap_emboss(&tube, bore, &plane(), std::slice::from_ref(&region), -1., None, true)).contains("bore"));
        assert!(err(wrap_emboss(&tube, face, &plane(), std::slice::from_ref(&region), -10., None, true)).contains("axis"));
        assert!(err(wrap_emboss(&tube, face, &plane(), &[rect(-40., 4., 40., 16.)], -1., None, true)).contains("wider"));
        assert!(err(wrap_emboss(&tube, face, &plane(), &[region], 0., None, true)).contains("depth"));
    }
}
