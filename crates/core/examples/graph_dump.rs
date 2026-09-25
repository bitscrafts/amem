//! Dump the concept graph (nodes+df, edges+df) to JSON so an analysis outside
//! the Rust build can test structural claims about it.
//!
//! Usage: `graph_dump <data_dir> <out.json>`

use agent_memory_core::graph::ConceptGraph;
use agent_memory_core::graph_lane::load_corpus;

fn main() {
    let mut a = std::env::args().skip(1);
    let dir = a.next().expect("usage: graph_dump <data_dir> <out.json>");
    let out = a.next().expect("usage: graph_dump <data_dir> <out.json>");
    let items = load_corpus(&std::path::PathBuf::from(&dir));
    let n_items = items.len();

    let g = ConceptGraph::new();
    {
        let all = items
            .iter()
            .map(|i| (i.content.as_str(), i.metadata.tags.as_slice()));
        g.rebuild_from_items(all);
    }
    let (_nodes, edges) = g.debug_shape();

    // df per concept: count items whose content/tags contain it as a concept.
    let mut df: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    for it in &items {
        for c in agent_memory_core::graph::extract_concepts(&it.content, &it.metadata.tags) {
            *df.entry(c).or_insert(0) += 1;
        }
    }

    let mut s = String::from("{\n");
    s.push_str(&format!("\"n_items\": {},\n", n_items));
    s.push_str("\"nodes\": {");
    let mut first = true;
    for (n, d) in &df {
        if !first {
            s.push(',');
        }
        first = false;
        s.push_str(&format!("{}:{}", json_str(n), d));
    }
    s.push_str("},\n");
    s.push_str("\"edges\": [");
    let mut first = true;
    let mut seen: std::collections::HashSet<(String, String)> = std::collections::HashSet::new();
    for (a, b, w) in &edges {
        // undirected: emit once, canonically ordered
        let (x, y) = if a <= b {
            (a.clone(), b.clone())
        } else {
            (b.clone(), a.clone())
        };
        if !seen.insert((x.clone(), y.clone())) {
            continue;
        }
        if !first {
            s.push(',');
        }
        first = false;
        s.push_str(&format!("[{},{},{}]", json_str(&x), json_str(&y), w));
    }
    s.push_str("]\n}\n");
    std::fs::write(&out, s).expect("write dump");
    println!("wrote {out}");
}

fn json_str(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}
