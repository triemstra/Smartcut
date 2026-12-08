
use crate::structs_enums::{FreeRect, Item, PackingResult, PlacedRect, Rect, SearchBudget};
use std::collections::HashSet;

const DEFAULT_PACKING_SEARCH_BUDGET: usize = 100_000;

/// Lightweight internal representation avoiding per-candidate `String` hex formatting.
#[derive(Clone, Copy)]
struct InternalPlacedRect {
    id: u32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    color: u32,
}

impl InternalPlacedRect {
    fn to_placed_rect(self) -> PlacedRect {
        PlacedRect {
            id: self.id,
            x: self.x,
            y: self.y,
            width: self.width,
            height: self.height,
            hex_color: format!("#{:06x}", self.color & 0x00ff_ffff),
        }
    }
}

#[derive(Clone)]
struct FastPackingState {
    free_rects: Vec<FreeRect>,
    remaining_mask: u16,
    placed_rects: Vec<InternalPlacedRect>,
    layout_hash: u128,
    largest_offcut_area: u128,
}

struct LazyRankedState {
    state: FastPackingState,
    contour_cut_count: Option<usize>,
}

impl LazyRankedState {
    fn get_or_compute_cuts(&mut self, stock_width: i32, stock_height: i32) -> usize {
        if let Some(cuts) = self.contour_cut_count {
            cuts
        } else {
            let cuts = contour_cut_count(&self.state.placed_rects, stock_width, stock_height);
            self.contour_cut_count = Some(cuts);
            cuts
        }
    }
}

/// Pure geometry helper kept standalone so nesting algorithms can call it without DOM coupling.
/// Sorts once by descending area (then x, y) so any containing rectangle must appear earlier.
pub fn prune_contained(free_rects: &mut Vec<FreeRect>) {
    if free_rects.len() <= 1 {
        return;
    }

    free_rects.sort_unstable_by(|a, b| {
        let area_a = i64::from(a.rect.width) * i64::from(a.rect.height);
        let area_b = i64::from(b.rect.width) * i64::from(b.rect.height);
        area_b
            .cmp(&area_a)
            .then_with(|| a.rect.x.cmp(&b.rect.x))
            .then_with(|| a.rect.y.cmp(&b.rect.y))
    });

    let mut write_idx = 0;
    for read_idx in 0..free_rects.len() {
        let rect = free_rects[read_idx].rect;
        // Because rects are sorted by descending area, any containing or duplicate rect
        // must already exist in `free_rects[..write_idx]`.
        let is_redundant = free_rects[..write_idx].iter().any(|other| {
            rect.x >= other.rect.x
                && rect.right() <= other.rect.right()
                && rect.y >= other.rect.y
                && rect.bottom() <= other.rect.bottom()
        });
        if !is_redundant {
            free_rects[write_idx] = free_rects[read_idx];
            write_idx += 1;
        }
    }
    free_rects.truncate(write_idx);
}

/// Zero-allocation maximal-rectangle split that writes directly into `out` and discards
/// slivers smaller than `min_dim` on either axis.
#[inline]
fn split_free_rect_into(free: &FreeRect, used: &Rect, min_dim: i32, out: &mut Vec<FreeRect>) {
    let f = free.rect;
    if !(f.x < used.right() && f.right() > used.x && f.y < used.bottom() && f.bottom() > used.y) {
        if f.width >= min_dim && f.height >= min_dim {
            out.push(*free);
        }
        return;
    }

    // 1. Left
    let left_w = used.x - f.x;
    if left_w >= min_dim && f.height >= min_dim {
        out.push(FreeRect {
            rect: Rect {
                x: f.x,
                y: f.y,
                width: left_w,
                height: f.height,
                color: f.color,
            },
        });
    }

    // 2. Right
    let right_w = f.right() - used.right();
    if right_w >= min_dim && f.height >= min_dim {
        out.push(FreeRect {
            rect: Rect {
                x: used.right(),
                y: f.y,
                width: right_w,
                height: f.height,
                color: f.color,
            },
        });
    }

    // 3. Top
    let top_h = used.y - f.y;
    if f.width >= min_dim && top_h >= min_dim {
        out.push(FreeRect {
            rect: Rect {
                x: f.x,
                y: f.y,
                width: f.width,
                height: top_h,
                color: f.color,
            },
        });
    }

    // 4. Bottom
    let bottom_h = f.bottom() - used.bottom();
    if f.width >= min_dim && bottom_h >= min_dim {
        out.push(FreeRect {
            rect: Rect {
                x: f.x,
                y: used.bottom(),
                width: f.width,
                height: bottom_h,
                color: f.color,
            },
        });
    }
}

/// Computes the true largest remaining free rectangle without intermediate sliver pruning,
/// ensuring wide offcuts pruned during earlier steps are never under-reported on complete layouts.
fn compute_exact_largest_offcut(
    stock_width: i32,
    stock_height: i32,
    placed_rects: &[InternalPlacedRect],
) -> u128 {
    let mut free_rects = vec![FreeRect {
        rect: Rect {
            x: 0,
            y: 0,
            width: stock_width,
            height: stock_height,
            color: 0,
        },
    }];
    let mut next_free = Vec::new();

    for placed in placed_rects {
        let used = Rect {
            x: placed.x,
            y: placed.y,
            width: placed.width,
            height: placed.height,
            color: 0,
        };
        next_free.clear();
        for free in &free_rects {
            split_free_rect_into(free, &used, 1, &mut next_free);
        }
        prune_contained(&mut next_free);
        std::mem::swap(&mut free_rects, &mut next_free);
    }

    largest_free_rect_area(&free_rects)
}

/// Commutative 128-bit dual SplitMix64 Zobrist hash for a placed rectangle.
/// XORing 128-bit placement hashes produces an order-independent layout fingerprint in O(1) time
/// with virtually zero collision probability.
#[inline]
fn zobrist_placement(id: u32, x: i32, y: i32, width: i32, height: i32) -> u128 {
    let mut h1 = (u64::from(id) << 32) ^ (x as u32 as u64);
    h1 = h1.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    h1 ^= ((y as u32 as u64) << 32) | (width as u32 as u64);
    h1 = (h1 ^ (h1 >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h1 ^= (height as u32 as u64).wrapping_mul(0x94d0_49bb_1331_11eb);
    h1 ^= h1 >> 31;

    let mut h2 = ((width as u32 as u64) << 32) ^ (height as u32 as u64);
    h2 = h2.wrapping_mul(0xd6e8_feb8_6659_fd93);
    h2 ^= ((x as u32 as u64) << 32) | (y as u32 as u64);
    h2 = (h2 ^ (h2 >> 32)).wrapping_mul(0xa076_1d64_78bd_642f);
    h2 ^= u64::from(id).wrapping_mul(0xe703_7ed1_a0b4_28db);
    h2 ^= h2 >> 29;

    (u128::from(h1) << 64) | u128::from(h2)
}

#[inline]
fn min_dim_for_mask(mask: u16, dimensions: &[(i32, i32)]) -> i32 {
    let mut m = mask;
    let mut min_dim = i32::MAX;
    while m != 0 {
        let idx = m.trailing_zeros() as usize;
        m &= m - 1;
        let (w, h) = dimensions[idx];
        min_dim = min_dim.min(w.min(h));
    }
    if min_dim == i32::MAX { 1 } else { min_dim }
}

#[inline]
fn can_fit_all_masked(free_rects: &[FreeRect], mask: u16, dimensions: &[(i32, i32)]) -> bool {
    let mut m = mask;
    while m != 0 {
        let idx = m.trailing_zeros() as usize;
        m &= m - 1;
        let (w, h) = dimensions[idx];
        if !can_fit_item(free_rects, w, h) {
            return false;
        }
    }
    true
}

impl SearchBudget {
    fn new(limit: usize) -> Self {
        Self { limit, explored: 0 }
    }

    fn try_consume(&mut self) -> bool {
        if self.explored == self.limit {
            return false;
        }
        self.explored += 1;
        true
    }
}

fn retain_top_state(
    frontier: &mut Vec<LazyRankedState>,
    state: FastPackingState,
    beam_width: usize,
    stock_width: i32,
    stock_height: i32,
) {
    if beam_width == 0 {
        return;
    }

    let largest_offcut_area = state.largest_offcut_area;

    if frontier.len() == beam_width {
        let worst_offcut = frontier.last().unwrap().state.largest_offcut_area;
        if largest_offcut_area < worst_offcut {
            return;
        }
    }

    let needs_tiebreak = frontier
        .iter()
        .any(|entry| entry.state.largest_offcut_area == largest_offcut_area);

    let candidate_cuts = if needs_tiebreak {
        Some(contour_cut_count(
            &state.placed_rects,
            stock_width,
            stock_height,
        ))
    } else {
        None
    };

    if frontier.len() == beam_width {
        let worst = frontier.last_mut().unwrap();
        if largest_offcut_area == worst.state.largest_offcut_area {
            let c_cuts = candidate_cuts.unwrap();
            let w_cuts = worst.get_or_compute_cuts(stock_width, stock_height);
            if c_cuts >= w_cuts {
                return;
            }
        }
    }

    let mut low = 0;
    let mut high = frontier.len();
    while low < high {
        let mid = low + (high - low) / 2;
        let mid_offcut = frontier[mid].state.largest_offcut_area;
        let is_better = if largest_offcut_area != mid_offcut {
            largest_offcut_area > mid_offcut
        } else {
            let c_cuts = candidate_cuts.unwrap();
            let m_cuts = frontier[mid].get_or_compute_cuts(stock_width, stock_height);
            c_cuts < m_cuts
        };

        if is_better {
            high = mid;
        } else {
            low = mid + 1;
        }
    }

    frontier.insert(
        low,
        LazyRankedState {
            state,
            contour_cut_count: candidate_cuts,
        },
    );
    if frontier.len() > beam_width {
        frontier.pop();
    }
}

pub fn pack_rectangles(
    stock_width: u32,
    stock_height: u32,
    items: &[Item],
) -> Result<PackingResult, String> {
    pack_rectangles_with_beam_width(stock_width, stock_height, items, 256)
}

pub(super) fn pack_rectangles_with_beam_width(
    stock_width: u32,
    stock_height: u32,
    items: &[Item],
    beam_width: usize,
) -> Result<PackingResult, String> {
    pack_rectangles_with_limits(
        stock_width,
        stock_height,
        items,
        beam_width,
        DEFAULT_PACKING_SEARCH_BUDGET,
    )
}

pub(super) fn pack_rectangles_with_limits(
    stock_width: u32,
    stock_height: u32,
    items: &[Item],
    beam_width: usize,
    search_budget_limit: usize,
) -> Result<PackingResult, String> {
    let stock_width = i32::try_from(stock_width)
        .map_err(|_| "Error -> Stock width exceeds the supported coordinate range".to_string())?;
    let stock_height = i32::try_from(stock_height)
        .map_err(|_| "Error -> Stock height exceeds the supported coordinate range".to_string())?;
    if stock_width <= 0 || stock_height <= 0 {
        return Err("Error -> Stock dimensions must be greater than zero".to_string());
    }
    let stock_area = u128::from(stock_width as u32) * u128::from(stock_height as u32);
    if items.is_empty() {
        return Ok(PackingResult {
            placed_rects: Vec::new(),
            largest_offcut_area: stock_area,
            contour_cut_count: 0,
            search_steps: 0,
            search_budget: search_budget_limit,
            search_budget_exhausted: false,
        });
    }
    if items.len() > 16 {
        return Err("Error -> Maximum of 16 items supported by nesting solver".to_string());
    }

    // Sort working items by descending area (and longest edge) so large anchor pieces are
    // placed first at (0, 0) and bitmask iteration proceeds naturally from largest to smallest.
    let mut sorted_items: Vec<&Item> = items.iter().collect();
    sorted_items.sort_by(|a, b| {
        let area_a = u64::from(a.width) * u64::from(a.height);
        let area_b = u64::from(b.width) * u64::from(b.height);
        area_b
            .cmp(&area_a)
            .then_with(|| a.width.max(a.height).cmp(&b.width.max(b.height)).reverse())
            .then_with(|| a.id.cmp(&b.id))
    });

    let mut total_items_area: u128 = 0;
    let dimensions = sorted_items
        .iter()
        .map(|item| {
            let width = i32::try_from(item.width).map_err(|_| {
                format!(
                    "Error -> Item ID {} width exceeds coordinate range",
                    item.id
                )
            })?;
            let height = i32::try_from(item.height).map_err(|_| {
                format!(
                    "Error -> Item ID {} height exceeds coordinate range",
                    item.id
                )
            })?;
            if width <= 0 || height <= 0 {
                return Err(format!(
                    "Error -> Item ID {} dimensions must be greater than zero",
                    item.id
                ));
            }
            total_items_area += u128::from(item.width) * u128::from(item.height);
            Ok((width, height))
        })
        .collect::<Result<Vec<_>, String>>()?;

    // Precompute theoretical upper bound on largest reusable offcut and lower bound on contour cuts.
    let max_possible_offcut = stock_area.saturating_sub(total_items_area);
    let min_possible_cuts = sorted_items.len().saturating_sub(1);

    let initial_mask: u16 = if sorted_items.len() == 16 {
        u16::MAX
    } else {
        (1u16 << sorted_items.len()) - 1
    };

    let initial_free_rects = vec![FreeRect {
        rect: Rect {
            x: 0,
            y: 0,
            width: stock_width,
            height: stock_height,
            color: 0,
        },
    }];

    let mut frontier = vec![FastPackingState {
        free_rects: initial_free_rects.clone(),
        remaining_mask: initial_mask,
        placed_rects: Vec::with_capacity(sorted_items.len()),
        layout_hash: 0,
        largest_offcut_area: stock_area,
    }];

    let mut best_internal: Option<(Vec<InternalPlacedRect>, u128, usize)> = None;
    let mut search_budget = SearchBudget::new(search_budget_limit);
    let mut budget_exhausted = false;

    let mut candidate_buf: Vec<(Rect, i32)> = Vec::with_capacity(32);
    let mut seen_layouts: HashSet<u128> = HashSet::with_capacity(beam_width * 8);

    'beam_search: while !frontier.is_empty() {
        let mut next_frontier: Vec<LazyRankedState> = Vec::with_capacity(beam_width);
        seen_layouts.clear();

        for state in frontier {
            // O(1) branch-and-bound pruning using cached `state.largest_offcut_area`.
            if let Some((_, best_offcut, _)) = &best_internal {
                if state.largest_offcut_area < *best_offcut {
                    continue;
                }
            }

            let is_root = state.placed_rects.is_empty();
            let mut iter_mask = state.remaining_mask;

            while iter_mask != 0 {
                let item_index = iter_mask.trailing_zeros() as usize;
                iter_mask &= iter_mask - 1;

                let next_mask = state.remaining_mask & !(1u16 << item_index);
                let min_remaining_dim = min_dim_for_mask(next_mask, &dimensions);

                let item = sorted_items[item_index];
                let (width, height) = dimensions[item_index];

                fitting_placements_into(
                    &state.free_rects,
                    width,
                    height,
                    is_root,
                    &mut candidate_buf,
                );

                for &(placement, _) in &candidate_buf {
                    let next_hash = state.layout_hash
                        ^ zobrist_placement(
                            item.id,
                            placement.x,
                            placement.y,
                            placement.width,
                            placement.height,
                        );
                    if !seen_layouts.insert(next_hash) {
                        continue;
                    }

                    if !search_budget.try_consume() {
                        budget_exhausted = true;
                        break 'beam_search;
                    }

                    let mut free_rects = Vec::with_capacity(state.free_rects.len() + 3);
                    for free in &state.free_rects {
                        split_free_rect_into(free, &placement, min_remaining_dim, &mut free_rects);
                    }
                    prune_contained(&mut free_rects);

                    let largest_offcut_area = largest_free_rect_area(&free_rects);
                    if next_mask != 0 {
                        if let Some((_, best_offcut, _)) = &best_internal {
                            if largest_offcut_area < *best_offcut {
                                continue;
                            }
                        }
                        if !can_fit_all_masked(&free_rects, next_mask, &dimensions) {
                            continue;
                        }
                    }

                    let mut placed_rects = Vec::with_capacity(sorted_items.len());
                    placed_rects.extend_from_slice(&state.placed_rects);
                    placed_rects.push(InternalPlacedRect {
                        id: item.id,
                        x: placement.x,
                        y: placement.y,
                        width: placement.width,
                        height: placement.height,
                        color: item.color,
                    });

                    if next_mask == 0 {
                        let offcut =
                            compute_exact_largest_offcut(stock_width, stock_height, &placed_rects);
                        let cuts = contour_cut_count(&placed_rects, stock_width, stock_height);
                        let is_better = best_internal.as_ref().map_or(true, |(_, b_off, b_cuts)| {
                            offcut > *b_off || (offcut == *b_off && cuts < *b_cuts)
                        });
                        if is_better {
                            best_internal = Some((placed_rects, offcut, cuts));
                            // Optimal-bound early exit: stop immediately if we hit both the
                            // theoretical maximum offcut and minimum possible contour cuts,
                            // or if zero offcut remains (`max_possible_offcut == 0`).
                            if offcut == max_possible_offcut
                                && (max_possible_offcut == 0 || cuts <= min_possible_cuts)
                            {
                                break 'beam_search;
                            }
                        }
                    } else if beam_width > 0 {
                        retain_top_state(
                            &mut next_frontier,
                            FastPackingState {
                                free_rects,
                                remaining_mask: next_mask,
                                placed_rects,
                                layout_hash: next_hash,
                                largest_offcut_area,
                            },
                            beam_width,
                            stock_width,
                            stock_height,
                        );
                    }
                }
            }
        }

        frontier = next_frontier
            .into_iter()
            .map(|ranked| ranked.state)
            .collect();
    }

    if let Some((placed, largest_offcut_area, contour_cut_count)) = best_internal {
        return Ok(PackingResult {
            placed_rects: placed
                .into_iter()
                .map(InternalPlacedRect::to_placed_rect)
                .collect(),
            largest_offcut_area,
            contour_cut_count,
            search_steps: search_budget.explored,
            search_budget: search_budget.limit,
            search_budget_exhausted: budget_exhausted,
        });
    }

    if budget_exhausted {
        return Err(format!(
            "Error -> Nesting search budget exhausted after {} candidate placements (limit {}) before a complete layout was found for stock ({}x{}); this does not prove that no layout exists",
            search_budget.explored, search_budget.limit, stock_width, stock_height
        ));
    }

    // Zero-allocation bitmask DFS fallback
    let fallback_state = FastPackingState {
        free_rects: initial_free_rects,
        remaining_mask: initial_mask,
        placed_rects: Vec::with_capacity(sorted_items.len()),
        layout_hash: 0,
        largest_offcut_area: stock_area,
    };
    let mut visited: HashSet<(u128, u16)> = HashSet::new();
    let fallback = match find_feasible_layout(
        &sorted_items,
        &dimensions,
        fallback_state,
        &mut visited,
        &mut search_budget,
    ) {
        Ok(Some(fallback)) => fallback,
        Ok(None) => {
            return Err(format!(
                "Error -> Nesting search completed without finding a layout among the explored placement candidates for stock ({}x{}) after {}; this does not prove that no layout exists",
                stock_width, stock_height, search_budget.explored
            ));
        }
        Err(()) => {
            return Err(format!(
                "Error -> Nesting search budget exhausted after {} candidate placements (limit {}) before a complete layout was found for stock ({}x{}); this does not prove that no layout exists",
                search_budget.explored, search_budget.limit, stock_width, stock_height
            ));
        }
    };

    let largest_offcut_area =
        compute_exact_largest_offcut(stock_width, stock_height, &fallback.placed_rects);
    let contour_cut_count = contour_cut_count(&fallback.placed_rects, stock_width, stock_height);

    Ok(PackingResult {
        placed_rects: fallback
            .placed_rects
            .into_iter()
            .map(InternalPlacedRect::to_placed_rect)
            .collect(),
        largest_offcut_area,
        contour_cut_count,
        search_steps: search_budget.explored,
        search_budget: search_budget.limit,
        search_budget_exhausted: false,
    })
}

fn find_feasible_layout(
    items: &[&Item],
    dimensions: &[(i32, i32)],
    state: FastPackingState,
    visited: &mut HashSet<(u128, u16)>,
    search_budget: &mut SearchBudget,
) -> Result<Option<FastPackingState>, ()> {
    if state.remaining_mask == 0 {
        return Ok(Some(state));
    }

    if !visited.insert((state.layout_hash, state.remaining_mask)) {
        return Ok(None);
    }

    let is_root = state.placed_rects.is_empty();
    let mut selected_item: Option<(usize, Vec<(Rect, i32)>)> = None;
    let mut scratch = Vec::with_capacity(16);

    let mut iter_mask = state.remaining_mask;
    while iter_mask != 0 {
        let item_index = iter_mask.trailing_zeros() as usize;
        iter_mask &= iter_mask - 1;

        let (width, height) = dimensions[item_index];
        fitting_placements_into(&state.free_rects, width, height, is_root, &mut scratch);
        if scratch.is_empty() {
            return Ok(None);
        }

        if selected_item
            .as_ref()
            .map_or(true, |(_, best)| scratch.len() < best.len())
        {
            selected_item = Some((item_index, std::mem::take(&mut scratch)));
        }
    }

    let Some((item_index, candidates)) = selected_item else {
        return Ok(None);
    };
    let item = items[item_index];
    let next_mask = state.remaining_mask & !(1u16 << item_index);
    let min_remaining_dim = min_dim_for_mask(next_mask, dimensions);

    for (placement, _) in candidates {
        if !search_budget.try_consume() {
            return Err(());
        }

        let mut free_rects = Vec::with_capacity(state.free_rects.len() + 3);
        for free in &state.free_rects {
            split_free_rect_into(free, &placement, min_remaining_dim, &mut free_rects);
        }
        prune_contained(&mut free_rects);

        if next_mask != 0 && !can_fit_all_masked(&free_rects, next_mask, dimensions) {
            continue;
        }

        let mut placed_rects = Vec::with_capacity(items.len());
        placed_rects.extend_from_slice(&state.placed_rects);
        placed_rects.push(InternalPlacedRect {
            id: item.id,
            x: placement.x,
            y: placement.y,
            width: placement.width,
            height: placement.height,
            color: item.color,
        });

        let next_hash = state.layout_hash
            ^ zobrist_placement(
                item.id,
                placement.x,
                placement.y,
                placement.width,
                placement.height,
            );
        let largest_offcut_area = largest_free_rect_area(&free_rects);

        let next = FastPackingState {
            free_rects,
            remaining_mask: next_mask,
            placed_rects,
            layout_hash: next_hash,
            largest_offcut_area,
        };
        if let Some(layout) =
            find_feasible_layout(items, dimensions, next, visited, search_budget)?
        {
            return Ok(Some(layout));
        }
    }

    Ok(None)
}

#[inline]
fn can_fit_item(free_rects: &[FreeRect], width: i32, height: i32) -> bool {
    free_rects.iter().any(|free| {
        (width <= free.rect.width && height <= free.rect.height)
            || (height <= free.rect.width && width <= free.rect.height)
    })
}

fn fitting_placements_into(
    free_rects: &[FreeRect],
    width: i32,
    height: i32,
    anchor_origin_only: bool,
    out: &mut Vec<(Rect, i32)>,
) {
    out.clear();
    let orientations = if width == height {
        [(width, height), (0, 0)]
    } else {
        [(width, height), (height, width)]
    };

    for free in free_rects {
        for &(placed_width, placed_height) in &orientations {
            if placed_width == 0
                || placed_width > free.rect.width
                || placed_height > free.rect.height
            {
                continue;
            }

            let leftover_width = free.rect.width - placed_width;
            let leftover_height = free.rect.height - placed_height;
            let score = leftover_width.min(leftover_height);

            // Symmetry reduction: when placing the first part on an empty sheet,
            // anchor exclusively to (0, 0) to eliminate 4-way mirror redundancy.
            if anchor_origin_only {
                if free.rect.x == 0 && free.rect.y == 0 {
                    out.push((
                        Rect {
                            x: 0,
                            y: 0,
                            width: placed_width,
                            height: placed_height,
                            color: free.rect.color,
                        },
                        score,
                    ));
                }
                continue;
            }

            let x_positions = [free.rect.x, free.rect.right() - placed_width];
            let y_positions = [free.rect.y, free.rect.bottom() - placed_height];

            for &x in &x_positions {
                for &y in &y_positions {
                    out.push((
                        Rect {
                            x,
                            y,
                            width: placed_width,
                            height: placed_height,
                            color: free.rect.color,
                        },
                        score,
                    ));
                }
            }
        }
    }

    // Deduplicate identical placements by coordinates, then rank by best short-side fit score
    out.sort_unstable_by_key(|&(rect, score)| (rect.x, rect.y, rect.width, rect.height, score));
    out.dedup_by(|a, b| {
        a.0.x == b.0.x && a.0.y == b.0.y && a.0.width == b.0.width && a.0.height == b.0.height
    });
    out.sort_unstable_by_key(|&(_, score)| score);
}

fn largest_free_rect_area(free_rects: &[FreeRect]) -> u128 {
    free_rects
        .iter()
        .map(|free| u128::from(free.rect.width as u32) * u128::from(free.rect.height as u32))
        .max()
        .unwrap_or(0)
}

fn contour_cut_count(rects: &[InternalPlacedRect], stock_width: i32, stock_height: i32) -> usize {
    fn count_merged_segments(mut segments: Vec<(i32, i32, i32)>) -> usize {
        segments.sort_unstable();
        let mut count = 0;
        let mut current: Option<(i32, i32, i32)> = None;

        for (line, start, end) in segments {
            match current {
                Some((current_line, current_start, current_end))
                    if current_line == line && start <= current_end =>
                {
                    current = Some((current_line, current_start, current_end.max(end)));
                }
                Some(_) => {
                    count += 1;
                    current = Some((line, start, end));
                }
                None => current = Some((line, start, end)),
            }
        }

        if current.is_some() {
            count += 1;
        }
        count
    }

    let mut horizontal = Vec::with_capacity(rects.len() * 2);
    let mut vertical = Vec::with_capacity(rects.len() * 2);

    for rect in rects {
        let right = rect.x + rect.width;
        let bottom = rect.y + rect.height;

        if rect.y > 0 {
            horizontal.push((rect.y, rect.x, right));
        }
        if bottom < stock_height {
            horizontal.push((bottom, rect.x, right));
        }
        if rect.x > 0 {
            vertical.push((rect.x, rect.y, bottom));
        }
        if right < stock_width {
            vertical.push((right, rect.y, bottom));
        }
    }

    count_merged_segments(horizontal) + count_merged_segments(vertical)
}