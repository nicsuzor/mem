//! Centrality metrics for knowledge graphs.
//!
//! Computes betweenness centrality (Brandes), PageRank (power iteration),
//! and per-node degree metrics over all edge types.

use crate::graph::Edge;
use std::collections::{HashMap, VecDeque};

/// Network metrics for a single node.
#[derive(Debug, Clone, serde::Serialize)]
pub struct NetworkMetrics {
    pub id: String,
    pub in_degree: usize,
    pub out_degree: usize,
    pub betweenness: f64,
    pub pagerank: f64,
}

/// Compute degree metrics for all nodes.
pub fn compute_degrees(node_ids: &[String], edges: &[Edge]) -> HashMap<String, (usize, usize)> {
    let mut degrees: HashMap<String, (usize, usize)> = HashMap::new();
    for id in node_ids {
        degrees.insert(id.clone(), (0, 0));
    }
    for e in edges {
        if let Some(d) = degrees.get_mut(&e.source) {
            d.1 += 1; // out_degree
        }
        if let Some(d) = degrees.get_mut(&e.target) {
            d.0 += 1; // in_degree
        }
    }
    degrees
}

/// Betweenness centrality via Brandes' algorithm.
///
/// Exact computation, O(V*E). Trivial at ~3.4k nodes.
/// Considers all edge types equally.
pub fn compute_betweenness_centrality(node_ids: &[String], edges: &[Edge]) -> HashMap<String, f64> {
    use rayon::prelude::*;

    if node_ids.is_empty() {
        return HashMap::new();
    }
    let mut sorted_ids: Vec<&str> = node_ids.iter().map(String::as_str).collect();
    sorted_ids.sort_unstable();
    sorted_ids.dedup();
    let n = sorted_ids.len();

    let id_to_idx: HashMap<&str, usize> = sorted_ids
        .iter()
        .enumerate()
        .map(|(i, &id)| (id, i))
        .collect();

    // Build canonical sorted adjacency list so BFS and accumulation are permutation-invariant
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    for e in edges {
        if let (Some(&si), Some(&ti)) = (
            id_to_idx.get(e.source.as_str()),
            id_to_idx.get(e.target.as_str()),
        ) {
            adj[si].push(ti);
        }
    }
    for neighbors in &mut adj {
        neighbors.sort_unstable();
    }

    let per_source: Vec<Vec<f64>> = (0..n)
        .into_par_iter()
        .map(|s| {
            let mut local_cb = vec![0.0f64; n];
            // BFS from s
            let mut stack: Vec<usize> = Vec::new();
            let mut pred: Vec<Vec<usize>> = vec![Vec::new(); n];
            let mut sigma = vec![0.0f64; n];
            let mut dist = vec![-1i64; n];

            sigma[s] = 1.0;
            dist[s] = 0;
            let mut queue: VecDeque<usize> = VecDeque::new();
            queue.push_back(s);

            while let Some(v) = queue.pop_front() {
                stack.push(v);
                for &w in &adj[v] {
                    if dist[w] < 0 {
                        dist[w] = dist[v] + 1;
                        queue.push_back(w);
                    }
                    if dist[w] == dist[v] + 1 {
                        sigma[w] += sigma[v];
                        pred[w].push(v);
                    }
                }
            }

            // Back-propagation
            let mut delta = vec![0.0f64; n];
            while let Some(w) = stack.pop() {
                for &v in &pred[w] {
                    delta[v] += (sigma[v] / sigma[w]) * (1.0 + delta[w]);
                }
                if w != s {
                    local_cb[w] += delta[w];
                }
            }
            local_cb
        })
        .collect();

    // Sum per-source contributions deterministically in canonical index order 0..n
    let mut cb = vec![0.0f64; n];
    for local in per_source {
        for (x, y) in cb.iter_mut().zip(local.iter()) {
            *x += *y;
        }
    }

    // Normalize (undirected normalization: divide by (n-1)(n-2))
    let norm = if n > 2 {
        1.0 / ((n - 1) as f64 * (n - 2) as f64)
    } else {
        1.0
    };

    sorted_ids
        .iter()
        .enumerate()
        .map(|(i, &id)| (id.to_string(), (cb[i] * norm * 10000.0).round() / 10000.0))
        .collect()
}

/// PageRank via power iteration (20 iterations, damping=0.85).
pub fn compute_pagerank(node_ids: &[String], edges: &[Edge]) -> HashMap<String, f64> {
    if node_ids.is_empty() {
        return HashMap::new();
    }

    let mut sorted_ids: Vec<&str> = node_ids.iter().map(String::as_str).collect();
    sorted_ids.sort_unstable();
    sorted_ids.dedup();
    let n = sorted_ids.len();

    let id_to_idx: HashMap<&str, usize> = sorted_ids
        .iter()
        .enumerate()
        .map(|(i, &id)| (id, i))
        .collect();

    // Build canonical sorted adjacency: out_edges[i] = sorted list of targets
    let mut out_edges: Vec<Vec<usize>> = vec![Vec::new(); n];
    for e in edges {
        if let (Some(&si), Some(&ti)) = (
            id_to_idx.get(e.source.as_str()),
            id_to_idx.get(e.target.as_str()),
        ) {
            out_edges[si].push(ti);
        }
    }
    for neighbors in &mut out_edges {
        neighbors.sort_unstable();
    }

    let d = 0.85f64;
    let base = (1.0 - d) / n as f64;
    let mut rank = vec![1.0 / n as f64; n];

    for _ in 0..20 {
        let mut new_rank = vec![base; n];
        for i in 0..n {
            if !out_edges[i].is_empty() {
                let share = rank[i] / out_edges[i].len() as f64;
                for &j in &out_edges[i] {
                    new_rank[j] += d * share;
                }
            } else {
                // Dangling node: distribute evenly
                let share = rank[i] / n as f64;
                for r in &mut new_rank {
                    *r += d * share;
                }
            }
        }
        rank = new_rank;
    }

    sorted_ids
        .iter()
        .enumerate()
        .map(|(i, &id)| (id.to_string(), (rank[i] * 10000.0).round() / 10000.0))
        .collect()
}

/// Compute all network metrics for a specific node.
pub fn compute_network_metrics(
    node_id: &str,
    node_ids: &[String],
    edges: &[Edge],
) -> Option<NetworkMetrics> {
    if !node_ids.contains(&node_id.to_string()) {
        return None;
    }

    let degrees = compute_degrees(node_ids, edges);
    let betweenness = compute_betweenness_centrality(node_ids, edges);
    let pagerank = compute_pagerank(node_ids, edges);

    let (in_deg, out_deg) = degrees.get(node_id).copied().unwrap_or((0, 0));

    Some(NetworkMetrics {
        id: node_id.to_string(),
        in_degree: in_deg,
        out_degree: out_deg,
        betweenness: betweenness.get(node_id).copied().unwrap_or(0.0),
        pagerank: pagerank.get(node_id).copied().unwrap_or(0.0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::EdgeType;

    #[test]
    fn test_shuffled_order_deterministic_betweenness_and_pagerank() {
        let base_nodes: Vec<String> = (0..12).map(|i| format!("n-{i:02}")).collect();
        let mut base_edges: Vec<Edge> = Vec::new();
        for i in 0..11 {
            base_edges.push(Edge {
                source: base_nodes[i].clone(),
                target: base_nodes[i + 1].clone(),
                edge_type: EdgeType::DependsOn,
            });
            if i + 2 < 12 {
                base_edges.push(Edge {
                    source: base_nodes[i].clone(),
                    target: base_nodes[i + 2].clone(),
                    edge_type: EdgeType::ContributesTo,
                });
            }
        }
        // Extra diamond & cycle edges for tie-breaking and float accumulation
        base_edges.push(Edge {
            source: "n-11".into(),
            target: "n-00".into(),
            edge_type: EdgeType::Link,
        });
        base_edges.push(Edge {
            source: "n-03".into(),
            target: "n-07".into(),
            edge_type: EdgeType::Link,
        });

        let baseline_bw = compute_betweenness_centrality(&base_nodes, &base_edges);
        let baseline_pr = compute_pagerank(&base_nodes, &base_edges);

        // Permute both node_ids and edges in multiple deterministic pseudo-random shuffles
        let mut reversed_nodes = base_nodes.clone();
        reversed_nodes.reverse();
        let mut reversed_edges = base_edges.clone();
        reversed_edges.reverse();

        let mut interleaved_nodes = Vec::new();
        for i in (0..base_nodes.len()).step_by(2) {
            interleaved_nodes.push(base_nodes[i].clone());
        }
        for i in (1..base_nodes.len()).step_by(2).rev() {
            interleaved_nodes.push(base_nodes[i].clone());
        }
        let mut rotated_edges = base_edges.clone();
        rotated_edges.rotate_left(7);

        for (nodes_perm, edges_perm) in [
            (reversed_nodes, reversed_edges),
            (interleaved_nodes, rotated_edges),
        ] {
            let bw = compute_betweenness_centrality(&nodes_perm, &edges_perm);
            let pr = compute_pagerank(&nodes_perm, &edges_perm);
            for id in &base_nodes {
                assert_eq!(
                    bw[id].to_bits(),
                    baseline_bw[id].to_bits(),
                    "betweenness must be bit-identical for {id} across input permutations"
                );
                assert_eq!(
                    pr[id].to_bits(),
                    baseline_pr[id].to_bits(),
                    "pagerank must be bit-identical for {id} across input permutations"
                );
            }
        }
    }
}
