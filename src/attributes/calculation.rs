//! Deterministic attribute calculation pipeline:
//! Base → Add → AddPercent → Multiply → Override → Clamp.
//!
//! Modifiers are ordered by `(priority, source)` before accumulation so the
//! result does not depend on insertion or iteration order. The last
//! `Override` in that order wins: highest priority, ties broken by the larger
//! [`SourceToken`](crate::SourceToken). NaN and infinities are rejected at the
//! API boundary; overflow saturates to finite `f32` bounds.
//!
//! Only `Stat` attributes accept modifiers. `Resource` attributes are pools
//! whose values come from their base plus `consume`/`restore`, clamped by
//! their bounds and optional `max_attribute`.

use super::{AttributeDefinition, AttributeError, AttributeModifier, ModifierOp};

fn saturate_f64(value: f64) -> f64 {
    if value.is_nan() {
        0.0
    } else if value == f64::INFINITY {
        f64::MAX
    } else if value == f64::NEG_INFINITY {
        f64::MIN
    } else {
        value
    }
}

fn to_f32(value: f64) -> f32 {
    let value = saturate_f64(value);
    if value >= f64::from(f32::MAX) {
        f32::MAX
    } else if value <= f64::from(f32::MIN) {
        f32::MIN
    } else {
        value as f32
    }
}

fn combine_ordered<'a>(
    base: f32,
    modifiers: impl IntoIterator<Item = &'a AttributeModifier>,
) -> Result<f32, AttributeError> {
    if !base.is_finite() {
        return Err(AttributeError::NonFinite);
    }

    let mut add = 0.0_f64;
    let mut add_percent = 0.0_f64;
    let mut multiply = 1.0_f64;
    let mut overridden: Option<f64> = None;
    for modifier in modifiers {
        if !modifier.operation.valid() {
            return Err(AttributeError::NonFinite);
        }
        match modifier.operation {
            ModifierOp::Add(value) => add = saturate_f64(add + f64::from(value)),
            ModifierOp::AddPercent(value) => {
                add_percent = saturate_f64(add_percent + f64::from(value));
            }
            ModifierOp::Multiply(value) => {
                multiply = saturate_f64(multiply * f64::from(value));
            }
            // Sorted order makes the last (highest priority, then source) win.
            ModifierOp::Override(value) => overridden = Some(f64::from(value)),
        }
    }

    let value = if let Some(value) = overridden {
        value
    } else {
        let mut value = saturate_f64(f64::from(base) + add);
        value = saturate_f64(value * saturate_f64(1.0 + add_percent));
        value = saturate_f64(value * multiply);
        value
    };
    Ok(to_f32(value))
}

/// Combine base + modifiers without applying bounds, assuming `modifiers` is
/// already filtered to `definition.id` and sorted by `(priority, source)`.
/// Runtime settlement uses this path with zero temporary allocations.
pub(crate) fn combine_unclamped_sorted(
    base: f32,
    modifiers: &[AttributeModifier],
) -> Result<f32, AttributeError> {
    combine_ordered(base, modifiers.iter())
}

/// Validate and combine base + modifiers without applying bounds. This public
/// path accepts modifiers in any order and in any attribute mix; the runtime
/// uses [`combine_unclamped_sorted`] directly on its already sorted storage.
pub(crate) fn combine_unclamped(
    definition: &AttributeDefinition,
    base: f32,
    modifiers: &[AttributeModifier],
) -> Result<f32, AttributeError> {
    let mut applicable: Vec<&AttributeModifier> = modifiers
        .iter()
        .filter(|modifier| modifier.attribute == definition.id)
        .collect();
    applicable.sort_by_key(|modifier| (modifier.priority, modifier.source));
    combine_ordered(base, applicable)
}

pub(crate) fn effective_bounds(
    definition: &AttributeDefinition,
    dynamic_max: Option<f32>,
) -> Result<(Option<f32>, Option<f32>), AttributeError> {
    if definition.min.is_some_and(|v| !v.is_finite())
        || definition.max.is_some_and(|v| !v.is_finite())
        || dynamic_max.is_some_and(|v| !v.is_finite())
    {
        return Err(AttributeError::NonFinite);
    }
    let min = definition.min;
    let max = match (definition.max, dynamic_max) {
        (Some(static_max), Some(dynamic_max)) => Some(static_max.min(dynamic_max)),
        (Some(static_max), None) => Some(static_max),
        (None, Some(dynamic_max)) => Some(dynamic_max),
        (None, None) => None,
    };
    Ok((min, max))
}

/// Clamp `value` to `[min, max]`. If the dynamic maximum falls below the
/// minimum, the maximum wins so a resource can never exceed its cap.
pub(crate) fn clamp_value(
    definition: &AttributeDefinition,
    value: f32,
    dynamic_max: Option<f32>,
) -> Result<f32, AttributeError> {
    if !value.is_finite() {
        return Err(AttributeError::NonFinite);
    }
    let (min, max) = effective_bounds(definition, dynamic_max)?;
    let mut value = value;
    if let Some(min) = min
        && value < min
    {
        value = min;
    }
    if let Some(max) = max
        && value > max
    {
        value = max;
    }
    Ok(value)
}

/// Public standalone calculation for tooling and tests. The [`AttributeSet`](super::AttributeSet)
/// uses the same implementation.
pub fn calculate_attribute(
    definition: &AttributeDefinition,
    base: f32,
    modifiers: &[AttributeModifier],
    dynamic_max: Option<f32>,
) -> Result<f32, AttributeError> {
    let value = if definition.kind == super::AttributeKind::Resource {
        if modifiers
            .iter()
            .any(|modifier| modifier.attribute == definition.id)
        {
            return Err(AttributeError::NotStat(definition.id));
        }
        if !base.is_finite() {
            return Err(AttributeError::NonFinite);
        }
        base
    } else {
        combine_unclamped(definition, base, modifiers)?
    };
    clamp_value(definition, value, dynamic_max)
}
