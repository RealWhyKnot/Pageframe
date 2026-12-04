#[cfg(windows)]
mod media_support;
mod scaled;
mod support;

mod background_filter;
mod background_tiles;
mod bidi_caret_edges;
mod block_in_inline;
mod block_in_inline_ng;
mod body_overflow;
mod border_corners;
mod border_curved_dashes;
mod border_dashed;
mod border_device_styles;
mod border_dotted;
mod border_double;
mod border_image;
mod boxless_rects;
mod broken_image_icon;
mod buttons;
mod canvas;
mod canvas_2d;
mod canvas_gradient;
mod canvas_image;
mod canvas_shapes;
mod canvas_text;
mod checkbox;
mod clip_path;
mod collapsed_borders;
mod collapsed_cells;
mod color_input;
mod column_rules;
mod container;
mod counters;
mod css_gradients;
mod date_input;
mod details;
mod details_triangle;
mod dialog_modal;
mod dir_auto;
#[cfg(target_os = "windows")]
mod directwrite;
mod empty_span_rects;
mod fieldset_legend;
mod filter_drop_shadow;
mod filters;
mod flex_aspect_ratio;
mod form_events;
mod form_frame_scale;
mod gradient_fractional;
#[cfg(target_os = "windows")]
mod hang_glyph_positions;
mod has;
mod host_embedding;
mod image_alt;
mod inline_bidi_breaks;
mod inline_bidi_controls;
mod inline_block_hit_order;
mod inline_boxes;
mod inline_group_lines;
mod inline_layers;
mod inline_struts;
mod interaction;
mod layout_units;
mod level_text;
mod line_clamp;
mod lists;
mod marker_shapes;
#[cfg(windows)]
mod media_playback;
mod multicol;
mod multicol_offsets;
mod object_fit;
mod offset_parent;
mod outline_and_shadow;
mod outline_parity;
mod outline_styles;
mod paint_order;
mod pixel_hits;
mod placeholder;
mod progress_meter;
mod propagated_decorations;
mod quirks_sheet;
mod range_input;
mod relative_inline;
mod relative_inline_hits;
mod render;
mod root_background;
mod root_scrollbar_gutter;
mod rounded_corners;
mod ruby;
mod ruby_annotation_space;
mod ruby_frame_line;
mod ruby_remaining;
mod ruby_selection;
#[cfg(target_os = "windows")]
mod script_fallback;
mod scrollbar_gutter;
mod select;
mod select_list;
mod select_multiple_label;
mod select_popup;
mod selection_nested;
mod sideways_text;
mod svg_clip;
mod svg_text;
mod synthetic_italic;
mod system_colors;
mod table_border_attr;
mod table_offset_parent;
mod tables;
mod tabs;
mod text_decoration;
mod text_hit_edges;
#[cfg(target_os = "windows")]
mod text_position;
mod text_shadow_blur;
mod text_spacing_trim;
mod todo;
mod transform;
mod ua_selectors;
mod vertical_align;
mod vertical_spans;
mod video_poster;
mod viewport_overflow;
mod visibility;
mod word_break;
mod writing_mode;

#[test]
fn all_test_files_are_included() {
    let listed = include_str!("all.rs");
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests");
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|ext| ext != "rs") {
            continue;
        }
        let name = path.file_stem().unwrap().to_str().unwrap();
        if name != "all" {
            assert!(
                listed
                    .lines()
                    .any(|line| line.trim() == format!("mod {name};")),
                "tests/{name}.rs is not listed in tests/all.rs"
            );
        }
    }
}
