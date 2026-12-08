use super::structs_enums::{FreeRect, Rect};
use super::{
    Item, MAX_CSV_DATA_RECORDS, MAX_CSV_FILE_SIZE_BYTES, SmartcutOrchestrator, pack_rectangles,
    pack_rectangles_with_beam_width, pack_rectangles_with_limits, prune_contained,
};
use std::collections::HashMap;

fn item(id: u32, width: u32, height: u32) -> Item {
    Item {
        id,
        width,
        height,
        color: 0,
    }
}

#[test]
fn pruning_removes_contained_and_duplicate_free_rectangles() {
    let rect = |x, y, width, height| FreeRect {
        rect: Rect {
            x,
            y,
            width,
            height,
            color: 0,
        },
    };
    let mut free_rects = vec![
        rect(0, 0, 10, 10),
        rect(2, 2, 2, 2),
        rect(10, 0, 3, 3),
        rect(0, 0, 10, 10),
    ];

    prune_contained(&mut free_rects);

    assert_eq!(free_rects.len(), 2);
    assert!(free_rects.iter().any(|free| {
        (free.rect.x, free.rect.y, free.rect.width, free.rect.height) == (0, 0, 10, 10)
    }));
    assert!(free_rects.iter().any(|free| {
        (free.rect.x, free.rect.y, free.rect.width, free.rect.height) == (10, 0, 3, 3)
    }));
}

fn palette_from_index_html() -> HashMap<u32, u32> {
    let html = include_str!("../index.html");
    (1..=10)
        .map(|id| {
            let marker = format!("id=\"palette-color-{id}\"");
            let start = html
                .find(&marker)
                .expect("each palette ID should have a swatch in index.html");
            let tag_end = html[start..]
                .find('>')
                .map(|offset| start + offset)
                .expect("palette swatch should have an opening tag");
            let swatch = &html[start..tag_end];
            let color = swatch
                .split("--palette-color:")
                .nth(1)
                .and_then(|value| value.split(';').next())
                .and_then(SmartcutOrchestrator::parse_palette_color)
                .expect("each swatch should define a valid palette color");
            (id, color)
        })
        .collect()
}

#[test]
fn csv_colors_are_ignored_and_palette_colors_follow_ids() {
    let palette = palette_from_index_html();
    let items = SmartcutOrchestrator::parse_csv_contents(
        "id,width,height,color\n0,30,20,not-a-color\n3,4,5,#000000\n10,2,3\n",
        &palette,
    )
    .unwrap();

    assert_eq!(items[0].color, 0xFFFFFF);
    assert_eq!(items[1].color, 0x3B82F6);
    assert_eq!(items[2].color, 0xBA55D3);
}

#[test]
fn csv_parser_accepts_a_utf8_bom_before_the_header() {
    let palette = palette_from_index_html();
    let items = SmartcutOrchestrator::parse_csv_contents(
        "\u{feff}id,width,height\n0,30,20\n1,10,10\n",
        &palette,
    )
    .unwrap();

    assert_eq!(items.len(), 2);
    assert_eq!((items[0].id, items[0].width, items[0].height), (0, 30, 20));
    assert_eq!((items[1].id, items[1].width, items[1].height), (1, 10, 10));
}

#[test]
fn csv_file_size_limit_accepts_boundary_and_rejects_larger_files() {
    assert!(SmartcutOrchestrator::validate_csv_file_size(MAX_CSV_FILE_SIZE_BYTES as f64).is_ok());
    let error = SmartcutOrchestrator::validate_csv_file_size((MAX_CSV_FILE_SIZE_BYTES + 1) as f64)
        .unwrap_err();
    assert!(error.contains("maximum size"));
    assert!(SmartcutOrchestrator::validate_csv_file_size(f64::NAN).is_err());
}

#[test]
fn csv_parser_limits_data_records_but_ignores_comments_and_header() {
    let palette = palette_from_index_html();
    let mut csv = String::from("# test manifest\nid,width,height\n\n");
    for id in 0..MAX_CSV_DATA_RECORDS {
        csv.push_str(&format!("{id},1,1\n"));
    }

    let items = SmartcutOrchestrator::parse_csv_contents(&csv, &palette).unwrap();
    assert_eq!(items.len(), MAX_CSV_DATA_RECORDS);

    csv.push_str("0,1,1\n");
    let error = SmartcutOrchestrator::parse_csv_contents(&csv, &palette).unwrap_err();
    assert!(error.contains("Maximum of 11 data records exceeded"));
}

#[test]
fn csv_parser_rejects_out_of_range_and_duplicate_ids_while_parsing() {
    let palette = palette_from_index_html();
    let out_of_range =
        SmartcutOrchestrator::parse_csv_contents("id,width,height\n11,1,1\n", &palette)
            .unwrap_err();
    assert!(out_of_range.contains("Line 2: ID 11 is out of range"));

    let duplicate = SmartcutOrchestrator::parse_csv_contents(
        "id,width,height\n0,30,20\n1,10,10\n1,8,8\n",
        &palette,
    )
    .unwrap_err();
    assert!(duplicate.contains("Line 4: Duplicate ID 1"));
}

#[test]
fn packs_rectangles_inside_stock_without_overlap() {
    let packing = pack_rectangles(
        100,
        100,
        &[item(1, 60, 60), item(2, 40, 60), item(3, 60, 40)],
    )
    .unwrap();

    for rect in &packing.placed_rects {
        assert!(rect.x >= 0 && rect.y >= 0);
        assert!(rect.x + rect.width <= 100);
        assert!(rect.y + rect.height <= 100);
    }

    for (index, a) in packing.placed_rects.iter().enumerate() {
        for b in packing.placed_rects.iter().skip(index + 1) {
            let overlaps = a.x < b.x + b.width
                && a.x + a.width > b.x
                && a.y < b.y + b.height
                && a.y + a.height > b.y;
            assert!(!overlaps, "rectangles {} and {} overlap", a.id, b.id);
        }
    }
}

#[test]
fn reports_when_search_finishes_without_finding_a_layout() {
    let error = pack_rectangles(100, 100, &[item(1, 60, 60), item(2, 60, 60)])
        .err()
        .expect("an impossible layout should return an error");

    assert!(error.contains("completed without finding a layout among the explored"));
    assert!(error.contains("does not prove that no layout exists"));
    assert!(!error.contains("budget exhausted"));
}

#[test]
fn reports_when_search_budget_expires_before_finding_a_layout() {
    let result = pack_rectangles_with_limits(100, 100, &[item(1, 60, 60)], 256, 0)
        .err()
        .expect("search budget should expire before finding a layout");

    assert!(result.contains("Nesting search budget exhausted"));
    assert!(result.contains("limit 0"));
    assert!(result.contains("does not prove that no layout exists"));
}

#[test]
fn rejects_zero_sized_items() {
    let zero_width = pack_rectangles(100, 100, &[item(1, 0, 60)])
        .err()
        .expect("a zero-width item should be rejected");
    assert!(zero_width.contains("Item ID 1 dimensions must be greater than zero"));

    let zero_height = pack_rectangles(100, 100, &[item(2, 60, 0)])
        .err()
        .expect("a zero-height item should be rejected");
    assert!(zero_height.contains("Item ID 2 dimensions must be greater than zero"));
}

#[test]
fn keeps_a_found_layout_when_budget_expires_during_optimization() {
    let packing =
        pack_rectangles_with_limits(30, 20, &[item(1, 20, 20), item(2, 10, 10)], 256, 3).unwrap();

    assert_eq!(packing.placed_rects.len(), 2);
    assert_eq!(packing.search_steps, 3);
    assert_eq!(packing.search_budget, 3);
    assert!(packing.search_budget_exhausted);
}

#[test]
fn fallback_finds_a_layout_when_the_beam_is_pruned_to_zero() {
    let packing = pack_rectangles_with_beam_width(
        100,
        100,
        &[item(1, 60, 60), item(2, 40, 60), item(3, 60, 40)],
        0,
    )
    .unwrap();

    assert_eq!(packing.placed_rects.len(), 3);
    for rect in &packing.placed_rects {
        assert!(rect.x >= 0 && rect.y >= 0);
        assert!(rect.x + rect.width <= 100);
        assert!(rect.y + rect.height <= 100);
    }
    for (index, a) in packing.placed_rects.iter().enumerate() {
        for b in packing.placed_rects.iter().skip(index + 1) {
            let overlaps = a.x < b.x + b.width
                && a.x + a.width > b.x
                && a.y < b.y + b.height
                && a.y + a.height > b.y;
            assert!(!overlaps, "rectangles {} and {} overlap", a.id, b.id);
        }
    }
}

#[test]
fn rotates_parts_when_needed_and_counts_shared_cut_once() {
    let packing = pack_rectangles(100, 60, &[item(1, 60, 100)]).unwrap();
    let rotated = &packing.placed_rects[0];
    assert_eq!((rotated.width, rotated.height), (100, 60));

    let packing = pack_rectangles(100, 100, &[item(1, 50, 100), item(2, 50, 100)]).unwrap();
    assert_eq!(packing.largest_offcut_area, 0);
    assert_eq!(packing.contour_cut_count, 1);
}

#[test]
fn packs_the_reported_smartcut_manifest() {
    let csv = r#"
# Smartcut Item Manifest
# Item: 0 must be stock dimensions
# Format: id (unique identifier 0 - 10), width, height
id,width,height
0,30,20
1,10,10
2,10,10
3,4,5
4,9,8
5,4,7
6,10,7
7,5,16
8,11,8
9,6,7
"#;
    let palette = palette_from_index_html();
    let items = SmartcutOrchestrator::parse_csv_contents(csv, &palette).unwrap();
    let (stock_width, stock_height, stock_area, parts_area) =
        SmartcutOrchestrator::validate_item_data(&items).unwrap();
    let parts: Vec<_> = items.iter().filter(|part| part.id != 0).cloned().collect();
    let packing = pack_rectangles(stock_width, stock_height, &parts).unwrap();

    assert_eq!((stock_width, stock_height), (30, 20));
    assert_eq!(stock_area, 600);
    assert_eq!(parts_area, stock_area);
    assert_eq!(packing.placed_rects.len(), parts.len());
    assert_eq!(packing.largest_offcut_area, 0);
    assert!(packing.search_steps <= packing.search_budget);
    assert!(!packing.search_budget_exhausted);
}
