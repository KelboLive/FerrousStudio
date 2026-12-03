//! Programs (factory presets): the VST3 "program change" parameter plus `IUnitInfo` names.

use serde::Serialize;
use vst3::ComPtr;
use vst3::Steinberg::Vst::*;
use vst3::Steinberg::*;

/// The plugin's program list as shown to the shell.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProgramInfo {
    /// The program-change parameter, or `None` when the plugin has no programs.
    pub param_id: Option<u32>,
    /// Index of the current program (`-1` when unknown).
    pub current: i32,
    pub list_name: String,
    pub programs: Vec<String>,
}

fn wstr(b: &[TChar]) -> String {
    let n = b.iter().position(|c| *c == 0).unwrap_or(b.len());
    String::from_utf16_lossy(&b[..n])
}

/// Finds the program-change parameter: `(info, normalized value)`.
fn program_param(c: &ComPtr<IEditController>) -> Option<(ParameterInfo, f64)> {
    unsafe {
        for i in 0..c.getParameterCount() {
            let mut info: ParameterInfo = std::mem::zeroed();
            if c.getParameterInfo(i, &mut info) != kResultOk {
                continue;
            }
            if info.flags & ParameterInfo_::ParameterFlags_::kIsProgramChange != 0 {
                return Some((info, c.getParamNormalized(info.id)));
            }
        }
    }
    None
}

/// The list for a plugin that has no controller.
pub fn read_none() -> ProgramInfo {
    ProgramInfo {
        param_id: None,
        current: -1,
        list_name: String::new(),
        programs: Vec::new(),
    }
}

/// Reads the program list from `controller`.
pub fn read(controller: &ComPtr<IEditController>) -> ProgramInfo {
    let Some((info, value)) = program_param(controller) else {
        return read_none();
    };
    let count = (info.stepCount + 1).max(1);
    let current = index_from_value(value, info.stepCount);
    let mut list_name = String::new();
    let mut names: Vec<String> = Vec::new();
    unsafe {
        if let Some(units) = controller.cast::<IUnitInfo>() {
            // The list is the one attached to the parameter's unit; failing that, the first list.
            let mut list_id = None;
            for u in 0..units.getUnitCount() {
                let mut ui: UnitInfo = std::mem::zeroed();
                if units.getUnitInfo(u, &mut ui) == kResultOk && ui.id == info.unitId {
                    list_id = Some(ui.programListId);
                }
            }
            for l in 0..units.getProgramListCount() {
                let mut li: ProgramListInfo = std::mem::zeroed();
                if units.getProgramListInfo(l, &mut li) != kResultOk {
                    continue;
                }
                if list_id.is_some_and(|id| id != li.id) || (list_id.is_none() && l > 0) {
                    continue;
                }
                list_name = wstr(&li.name);
                for p in 0..li.programCount {
                    let mut s: String128 = [0; 128];
                    if units.getProgramName(li.id, p, &mut s) == kResultOk {
                        names.push(wstr(&s));
                    } else {
                        names.push(format!("Program {}", p + 1));
                    }
                }
                break;
            }
        }
    }
    if names.is_empty() {
        names = (0..count).map(|i| format!("Program {}", i + 1)).collect();
    }
    ProgramInfo {
        param_id: Some(info.id),
        current,
        list_name,
        programs: names,
    }
}

/// Normalised parameter value for program `index` of `steps + 1` programs.
pub fn value_from_index(index: i32, steps: i32) -> f64 {
    if steps <= 0 {
        0.0
    } else {
        f64::from(index.clamp(0, steps)) / f64::from(steps)
    }
}

/// Program index for a normalised value.
pub fn index_from_value(value: f64, steps: i32) -> i32 {
    if steps <= 0 {
        0
    } else {
        (value.clamp(0.0, 1.0) * f64::from(steps)).round() as i32
    }
}

/// `(param id, normalised value, program count)` for selecting program `index`.
pub fn select(controller: &ComPtr<IEditController>, index: i32) -> Option<(u32, f64, i32)> {
    let (info, _) = program_param(controller)?;
    if index < 0 || index > info.stepCount.max(0) {
        return None;
    }
    Some((
        info.id,
        value_from_index(index, info.stepCount),
        info.stepCount + 1,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn program_values_round_trip() {
        for steps in [1, 4, 127] {
            for i in 0..=steps {
                assert_eq!(index_from_value(value_from_index(i, steps), steps), i);
            }
        }
        assert_eq!(value_from_index(9, 3), 1.0);
        assert_eq!(value_from_index(-4, 3), 0.0);
        assert_eq!(value_from_index(1, 0), 0.0);
        assert_eq!(index_from_value(0.7, 0), 0);
    }
}
