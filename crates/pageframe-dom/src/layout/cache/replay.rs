use taffy::{
    AvailableSpace, LayoutInput, LayoutOutput, Line, RequestedAxis, RunMode, Size, SizingMode,
};

use super::{
    BOTH_SIGN_BITS_MASK, CacheKey, CacheMode, CompactLayoutCache, INFINITY_BITS, NEG_INFINITY_BITS,
    SIGN_BIT_1, SIGN_BIT_2,
};

const SIGN_BIT: u32 = 1 << 31;

pub(crate) struct RecordedLayouts {
    pub(crate) measures: Vec<(LayoutInput, Size<f32>)>,
    pub(crate) final_input: LayoutInput,
    pub(crate) final_output: LayoutOutput,
}

fn halves(bits: u64) -> (u32, u32) {
    let low_mask = u64::from(u32::MAX);
    (
        u32::try_from(bits >> 32).unwrap_or_default(),
        u32::try_from(bits & low_mask).unwrap_or_default(),
    )
}

fn known_and_available(bits: u32) -> (Option<f32>, AvailableSpace) {
    if bits == NEG_INFINITY_BITS {
        (None, AvailableSpace::MinContent)
    } else if bits == INFINITY_BITS {
        (None, AvailableSpace::MaxContent)
    } else if bits & SIGN_BIT != 0 {
        (None, AvailableSpace::Definite(-f32::from_bits(bits)))
    } else {
        let known = f32::from_bits(bits);
        (Some(known), AvailableSpace::Definite(known))
    }
}

fn parent_length(bits: u32) -> Option<f32> {
    let bits = bits & !SIGN_BIT;
    (bits != INFINITY_BITS).then(|| f32::from_bits(bits))
}

impl CacheMode {
    fn sizing_mode(self) -> SizingMode {
        if self.0 & Self::INHERENT_SIZE_BIT != 0 {
            SizingMode::InherentSize
        } else {
            SizingMode::ContentSize
        }
    }

    fn collapsible_margins(self) -> Line<bool> {
        Line {
            start: self.0 & Self::COLLAPSIBLE_START_MARGIN_BIT != 0,
            end: self.0 & Self::COLLAPSIBLE_END_MARGIN_BIT != 0,
        }
    }
}

impl CacheKey {
    fn input(&self, run_mode: RunMode) -> Option<LayoutInput> {
        let (width_bits, height_bits) = halves(self.kd_available_space);
        let (known_width, available_width) = known_and_available(width_bits);
        let (known_height, available_height) = known_and_available(height_bits);
        let (parent_width, parent_height) = halves(self.parent_size);
        let axis = match self.parent_size & BOTH_SIGN_BITS_MASK {
            SIGN_BIT_1 => RequestedAxis::Horizontal,
            SIGN_BIT_2 => RequestedAxis::Vertical,
            _ => RequestedAxis::Both,
        };
        let input = LayoutInput {
            run_mode,
            sizing_mode: self.mode.sizing_mode(),
            axis,
            known_dimensions: Size {
                width: known_width,
                height: known_height,
            },
            known_dimensions_are_definite: self.known_dimensions_are_definite,
            parent_size: Size {
                width: parent_length(parent_width),
                height: parent_length(parent_height),
            },
            available_space: Size {
                width: available_width,
                height: available_height,
            },
            vertical_margins_are_collapsible: self.mode.collapsible_margins(),
        };
        (Self::from(&input) == *self).then_some(input)
    }
}

impl CompactLayoutCache {
    pub(crate) fn recorded_layouts(&self) -> Option<RecordedLayouts> {
        if !self.has_final_entry() || self.unverifiable {
            return None;
        }
        let final_input = self.final_key().input(RunMode::PerformLayout)?;
        let entries = self
            .extra
            .as_deref()
            .and_then(|extra| extra.measure_entries.as_deref());
        let mut measures = Vec::new();
        for entry in entries.into_iter().flatten().flatten() {
            measures.push((entry.key.input(RunMode::ComputeSize)?, entry.content));
        }
        Some(RecordedLayouts {
            measures,
            final_input,
            final_output: self.reconstruct_final_output(),
        })
    }

    pub(crate) fn mark_unverifiable(&mut self) {
        self.unverifiable = true;
    }

    pub(crate) fn forget_measures(&mut self) {
        if let Some(extra) = self.extra.as_deref_mut() {
            extra.measure_entries = None;
        }
        self.prune_extra_if_empty();
        self.recently_used_entries = 0;
        self.next_measure_entry = 0;
        self.unverifiable = true;
    }
}
