//! The documents `defaults` and `plan` return.

use serde_json::{json, Value};

use crate::model::*;
use crate::plan::{placed_to_value, visibility, Behaviour, Plan};

pub fn render(schema: &str, input: &Input, mode: Mode, canvas: (u32, u32), plan: &Plan) -> Value {
    let (top, bottom) = safe_area(canvas.0, canvas.1);
    let mut placements = Vec::new();
    let mut items = Vec::new();
    let mut cropped = Vec::new();
    let mut hidden = Vec::new();
    for (p, origin) in plan.placements.iter().zip(&plan.origin) {
        let name = input
            .scene
            .items
            .iter()
            .find(|i| i.id == p.placement.item_id)
            .map_or(String::new(), |i| i.name.clone());
        placements.push(placed_to_value(&p.placement));
        let behaviour = if *origin == "existing" {
            "existing"
        } else {
            p.behaviour.name()
        };
        items.push(json!({
            "item_id": p.placement.item_id,
            "name": name,
            "role": p.role.name(),
            "origin": origin,
            "behaviour": behaviour,
            "size": p.size.map(|(s, _)| json!([s.0, s.1])),
            "size_basis": p.size.map(|(_, b)| b.name()),
            "approximations": p.approximations,
        }));
        if !p.placement.visible {
            let reason = match &p.behaviour {
                Behaviour::Hidden(r) => *r,
                _ => "hidden_by_placement",
            };
            hidden.push(json!({ "item_id": p.placement.item_id, "name": name, "reason": reason }));
        } else if let Some((size, _)) = p.size {
            let v = visibility(&p.placement.transform, size, canvas);
            if v.fraction < 0.999 {
                let names = ["left", "right", "top", "bottom"];
                let edges: Vec<&str> = names
                    .iter()
                    .zip(v.edges)
                    .filter(|(_, e)| *e)
                    .map(|(n, _)| *n)
                    .collect();
                cropped.push(json!({
                    "item_id": p.placement.item_id, "name": name,
                    "visible_fraction": (v.fraction * 1000.0).round() / 1000.0,
                    "edges": edges,
                }));
            }
        }
    }
    json!({
        "schema": schema,
        "mode": mode.name(),
        "canvas": [canvas.0, canvas.1],
        "main_canvas": [input.main.0, input.main.1],
        "safe_area": { "top": top, "bottom": bottom, "advisory": true },
        "placements": placements,
        "items": items,
        "cropped": cropped,
        "hidden": hidden,
        "skipped": plan.skipped.iter().map(|(id, n, r)| json!({ "item_id": id, "name": n, "reason": r })).collect::<Vec<_>>(),
        "notes": plan.notes,
    })
}
