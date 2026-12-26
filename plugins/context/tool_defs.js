const ui = require("@opencode/ui");
const views = require("./raw_modal_views");

const HEADER_RE = /^=== (.+?)(?: \(~\d+ tok\))? ===$/;

function asDefs(value) {
    const list = Array.isArray(value) ? value : [value];
    return list.filter((t) => t && typeof t === "object" && typeof t.name === "string");
}

function parse(text) {
    const raw = String(text || "").trim();
    if (!raw) return null;
    try {
        const defs = asDefs(JSON.parse(raw));
        if (defs.length > 0) return defs;
    } catch (_e) {}
    const out = [];
    let cur = null;
    for (const line of raw.split("\n")) {
        const m = HEADER_RE.exec(line);
        if (m) {
            cur = { name: m[1], body: [] };
            out.push(cur);
        } else if (cur) {
            cur.body.push(line);
        }
    }
    const defs = out.map((d) => {
        const body = d.body.join("\n").trim();
        try {
            const parsed = asDefs(JSON.parse(body))[0];
            if (parsed) return parsed;
        } catch (_e) {}
        return { name: d.name, description: body };
    });
    return defs.length > 0 ? defs : null;
}

function resolve(ps) {
    if (!ps || ps.status !== "ready") return null;
    if (ps.toolDefs !== undefined) return ps.toolDefs;
    ps.toolDefs = parse(ps.text);
    return ps.toolDefs;
}

function typeOf(s) {
    if (!s || typeof s !== "object") return "";
    if (Array.isArray(s.enum)) return s.enum.map((v) => JSON.stringify(v)).join(" | ");
    if (s.const !== undefined) return JSON.stringify(s.const);
    const alts = s.anyOf || s.oneOf;
    if (Array.isArray(alts)) return alts.map(typeOf).filter(Boolean).join(" | ");
    const t = Array.isArray(s.type) ? s.type.join(" | ") : s.type || "";
    if (t === "array" && s.items) return `${typeOf(s.items) || "any"}[]`;
    return t;
}

function schemaView(schema, emptyText) {
    if (!schema || typeof schema !== "object") {
        return [ui.text(emptyText, { size: 12.5, color: "text-faint" })];
    }
    const props = schema.properties && typeof schema.properties === "object" ? schema.properties : {};
    const required = new Set(Array.isArray(schema.required) ? schema.required : []);
    const names = Object.keys(props);
    const rows = names.map((name) => {
        const p = props[name] || {};
        const head = ui.row({ gap: 8, align: "center" }, [
            ui.text(name, { size: 12.5, mono: true, weight: "medium", color: "text-chrome" }),
            ui.text(typeOf(p), { size: 11.5, mono: true, color: "text-faint", truncate: true, shrink: true, minW: 0 }),
            required.has(name) ? ui.text("required", { size: 10.5, weight: "medium", color: "status-warning" }) : ui.box({}),
        ]);
        const desc = typeof p.description === "string" && p.description.trim()
            ? ui.markdown({ source: p.description, size: "small", color: "text-muted" })
            : null;
        return ui.col({ w: "full", gap: 4, py: 8 }, desc ? [head, desc] : [head]);
    });
    const parts = names.length > 0
        ? [ui.col({ w: "full", gap: 0 }, rows)]
        : [ui.text("No parameters", { size: 12.5, color: "text-faint" })];
    parts.push(
        ui.box({ w: "full", h: 0.5, fill: "border-weak", my: 6 }),
        ui.text("Raw schema", { size: 11, weight: "medium", color: "text-faint" }),
        ui.code({ content: JSON.stringify(schema, null, 2), language: "json", wrap: true })
    );
    return parts;
}

const TABS = [
    ["description", "Description"],
    ["input", "Input schema"],
    ["output", "Output schema"],
];

function render(env, view, S, rm, defs) {
    const sel = Math.min(rm.toolDefSel || 0, defs.length - 1);
    const tab = rm.toolDefTab || "description";
    const t = defs[sel];
    const list = ui.col(
        { w: 200, h: "full", minH: 0, shrink: false, scrollY: true, py: 8, px: 6, gap: 1 },
        defs.map((d, i) => ui.row(
            {
                key: `td-${i}`,
                role: "button",
                label: d.name,
                w: "full",
                h: 28,
                px: 8,
                radius: 5,
                align: "center",
                shrink: false,
                fill: i === sel ? "surface-2" : undefined,
                hover: i === sel ? "surface-2" : "surface-hover",
                press: "surface-press",
                hoverTransition: 0,
                onPress: view.Handler(() => {
                    if (env.state.rawModal !== rm) return;
                    rm.toolDefSel = i;
                    S.bump(env);
                }),
            },
            [ui.text(d.name, { size: 12.5, mono: true, weight: i === sel ? "medium" : "regular", color: i === sel ? "text-chrome" : "text-muted", truncate: true, shrink: true, minW: 0 })]
        ))
    );
    const tabs = ui.row({ w: "full", h: 36, px: 16, gap: 2, align: "center", shrink: false }, TABS.map(([id, label]) => views.pillBtn(
        view,
        {
            key: `td-tab-${id}`,
            label,
            h: 24,
            px: 8,
            active: tab === id,
            onPress: () => {
                if (env.state.rawModal !== rm) return;
                rm.toolDefTab = id;
                S.bump(env);
            },
        },
        [ui.text(label, { size: 12, weight: tab === id ? "medium" : "regular", color: tab === id ? "text-chrome" : "text-muted", noWrap: true })]
    )));
    let content;
    if (tab === "input") {
        content = schemaView(t.inputSchema || t.parameters || t.input_schema, "This tool takes no input");
    } else if (tab === "output") {
        content = schemaView(t.outputSchema || t.output_schema, "This tool doesn't declare an output schema");
    } else {
        const desc = typeof t.description === "string" ? t.description.trim() : "";
        content = [desc ? ui.markdown({ source: desc }) : ui.text("No description", { size: 12.5, color: "text-faint" })];
    }
    const pane = ui.col({ w: "full", grow: 1, minW: 0, h: "full", minH: 0 }, [
        ui.row({ w: "full", px: 16, pt: 12, gap: 8, align: "center", shrink: false }, [
            ui.text(t.name, { size: 14, mono: true, weight: "medium", color: "text-chrome", truncate: true, shrink: true, minW: 0 }),
        ]),
        tabs,
        ui.box({ w: "full", h: 0.5, fill: "border-weak", shrink: false }),
        ui.col({ key: `td-body-${sel}-${tab}`, w: "full", grow: 1, minH: 0, scrollY: true, px: 16, py: 14, gap: 10 }, content),
    ]);
    return ui.row({ w: "full", grow: 1, minH: 0 }, [
        list,
        ui.box({ w: 0.5, h: "full", fill: "border-weak", shrink: false }),
        pane,
    ]);
}

module.exports = { parse, resolve, render };
