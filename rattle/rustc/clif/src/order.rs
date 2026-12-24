// Copyright 2026 Helix Aero
// SPDX-License-Identifier: Apache-2.0

//! The order of a function's blocks.
//!
//! The flat IR is a list, in which a value lives from its operation to its last use and a loop is a
//! stretch between two marks. So each loop is contiguous here, and each block comes after those
//! that dominate it. A loop with several ways in gets a place in front of it, which picks the way
//! by a number.

use cranelift_codegen::entity::{EntityRef, SecondaryMap};
use cranelift_codegen::ir::{Block, Function};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Item {
    Block(Block),
    /// The start of the loop with this number.
    Start(u32),
    End(u32),
}

#[derive(Clone, Debug)]
pub struct Loop {
    /// The blocks that are reached from outside, and from the end of a turn.
    pub entries: Vec<Block>,
}

#[derive(Debug, Default)]
pub struct Order {
    pub items: Vec<Item>,
    pub loops: Vec<Loop>,
}

struct Graph {
    successors: Vec<Vec<u32>>,
    is_cold: Vec<bool>,
}

pub fn order(func: &Function, entry: Block) -> Order {
    let count = func.dfg.num_blocks();
    let mut graph = Graph {
        successors: vec![Vec::new(); count],
        is_cold: vec![false; count],
    };
    let mut seen: SecondaryMap<Block, bool> = SecondaryMap::new();
    let mut blocks = Vec::new();
    let mut left = vec![entry];
    seen[entry] = true;
    while let Some(block) = left.pop() {
        blocks.push(block.index() as u32);
        graph.is_cold[block.index()] = func.layout.is_cold(block);
        let Some(last) = func.layout.last_inst(block) else {
            continue;
        };
        for call in func.dfg.insts[last]
            .branch_destination(&func.dfg.jump_tables, &func.dfg.exception_tables)
        {
            let next = call.block(&func.dfg.value_lists);
            graph.successors[block.index()].push(next.index() as u32);
            if !seen[next] {
                seen[next] = true;
                left.push(next);
            }
        }
    }

    let mut order = Order::default();
    let mut layout = Layout {
        graph: &graph,
        order: &mut order,
        region: vec![0; count],
        cut: vec![false; count],
        index: vec![0; count],
        low: vec![0; count],
        latest: 1,
    };
    for &block in &blocks {
        layout.region[block as usize] = 1;
    }
    layout.lay(&blocks, &[entry.index() as u32], 1);
    order
}

struct Layout<'a> {
    graph: &'a Graph,
    order: &'a mut Order,
    /// Which stretch each block is being laid in.
    region: Vec<u32>,
    /// The entries of loops that are open. The ways to them are the ends of turns.
    cut: Vec<bool>,
    index: Vec<u32>,
    low: Vec<u32>,
    latest: u32,
}

impl Layout<'_> {
    /// Lays the blocks of one region, which are reached from the `roots`.
    fn lay(&mut self, blocks: &[u32], roots: &[u32], region: u32) {
        for component in self.components(blocks, roots, region).into_iter().rev() {
            let first = component[0];
            let turns = component.len() > 1
                || self.graph.successors[first as usize].contains(&first) && !self.cut[first as usize];
            if !turns {
                self.order.items.push(Item::Block(Block::new(first as usize)));
                continue;
            }

            self.latest += 1;
            let inner = self.latest;
            for &block in &component {
                self.region[block as usize] = inner;
            }
            let entries = self.entries(blocks, roots, &component, inner);
            let number = self.order.loops.len() as u32;
            self.order.loops.push(Loop {
                entries: entries.iter().map(|&it| Block::new(it as usize)).collect(),
            });
            for &entry in &entries {
                self.cut[entry as usize] = true;
            }
            self.order.items.push(Item::Start(number));
            self.lay(&component, &entries, inner);
            self.order.items.push(Item::End(number));
            for &entry in &entries {
                self.cut[entry as usize] = false;
            }
        }
    }

    fn entries(&self, blocks: &[u32], roots: &[u32], component: &[u32], inner: u32) -> Vec<u32> {
        let mut entries: Vec<u32> = roots
            .iter()
            .copied()
            .filter(|&it| self.region[it as usize] == inner)
            .collect();
        for &block in blocks {
            if self.region[block as usize] == inner {
                continue;
            }
            for &next in &self.graph.successors[block as usize] {
                if self.region[next as usize] == inner && !entries.contains(&next) {
                    entries.push(next);
                }
            }
        }
        debug_assert!(!entries.is_empty() && entries.len() <= component.len());
        entries.sort_unstable();
        entries
    }

    /// Tarjan's algorithm. A component comes after all that it leads to.
    fn components(&mut self, blocks: &[u32], roots: &[u32], region: u32) -> Vec<Vec<u32>> {
        const DONE: u32 = u32::MAX;
        for &block in blocks {
            self.index[block as usize] = 0;
        }
        let (mut found, mut open, mut count) = (Vec::new(), Vec::new(), 0);
        let mut work: Vec<(u32, usize, Vec<u32>)> = Vec::new();
        for &root in roots {
            if self.index[root as usize] != 0 {
                continue;
            }
            count += 1;
            self.index[root as usize] = count;
            self.low[root as usize] = count;
            open.push(root);
            work.push((root, 0, self.next_ones(root, region)));
            while let Some((block, at, nexts)) = work.last_mut() {
                let block = *block;
                if let Some(&next) = nexts.get(*at) {
                    *at += 1;
                    let index = self.index[next as usize];
                    if index == 0 {
                        count += 1;
                        self.index[next as usize] = count;
                        self.low[next as usize] = count;
                        open.push(next);
                        let nexts = self.next_ones(next, region);
                        work.push((next, 0, nexts));
                    } else if index != DONE {
                        self.low[block as usize] = self.low[block as usize].min(index);
                    }
                    continue;
                }
                work.pop();
                let low = self.low[block as usize];
                if let Some((outer, ..)) = work.last() {
                    self.low[*outer as usize] = self.low[*outer as usize].min(low);
                }
                if low == self.index[block as usize] {
                    let start = open.iter().rposition(|&it| it == block).unwrap();
                    let component = open.split_off(start);
                    for &it in &component {
                        self.index[it as usize] = DONE;
                    }
                    found.push(component);
                }
            }
        }
        found
    }

    /// The rare ways first, since what is visited first lands last.
    fn next_ones(&self, block: u32, region: u32) -> Vec<u32> {
        let all = &self.graph.successors[block as usize];
        let ours = |it: &u32| self.region[*it as usize] == region && !self.cut[*it as usize];
        let mut nexts = Vec::with_capacity(all.len());
        nexts.extend(all.iter().copied().filter(|it| ours(it) && self.graph.is_cold[*it as usize]));
        nexts.extend(all.iter().rev().copied().filter(|it| ours(it) && !self.graph.is_cold[*it as usize]));
        nexts
    }
}
