//! Sparse matrix set-up: a literal port of `createsparse()` in EPANET's
//! `smatrix.c`. The adjacency lists are singly linked lists to which C
//! *prepends*; their order decides the ordering and the fill-in, so they are
//! kept as linked lists here too (in one arena, set-up time only). The
//! results are flat arrays (struct of arrays, 1-based as in EPANET so the
//! Cholesky port in M4 can follow EPANET's loops index for index).

// A literal port: index loops mirror the C loops index for index.
#![allow(clippy::needless_range_loop)]

use super::genmmd::genmmd;

const NIL: u32 = u32::MAX;

/// EPANET's `Adjlist`: one linked list per node (1-based), new items first.
pub(crate) struct AdjLists {
    head: Vec<u32>,
    next: Vec<u32>,
    node: Vec<i32>,
    link: Vec<i32>,
}

impl AdjLists {
    fn new(nnodes: usize, cap: usize) -> Self {
        AdjLists {
            head: vec![NIL; nnodes + 1],
            next: Vec::with_capacity(cap),
            node: Vec::with_capacity(cap),
            link: Vec::with_capacity(cap),
        }
    }

    /// Prepend (node, link) to node i's list.
    fn push_front(&mut self, i: usize, node: i32, link: i32) {
        let e = self.next.len() as u32;
        self.next.push(self.head[i]);
        self.node.push(node);
        self.link.push(link);
        self.head[i] = e;
    }

    /// Iterator over entry indexes of node i's list.
    fn iter(&self, i: usize) -> ListIter<'_> {
        ListIter { lists: self, cur: self.head[i] }
    }
}

pub(crate) struct ListIter<'a> {
    lists: &'a AdjLists,
    cur: u32,
}

impl Iterator for ListIter<'_> {
    type Item = usize;
    fn next(&mut self) -> Option<usize> {
        if self.cur == NIL {
            return None;
        }
        let e = self.cur as usize;
        self.cur = self.lists.next[e];
        Some(e)
    }
}

/// EPANET's sparse structures (`Smatrix`) after `createsparse`, 1-based with
/// `[0]` unused, values as in C.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sparse {
    /// Number of off-diagonal coefficients (links, less parallel ones, plus fill-in).
    pub ncoeffs: usize,
    /// `Order[k]`: node in row k (nodes 1..=Nnodes).
    pub order: Vec<u32>,
    /// `Row[i]`: row of node i.
    pub row: Vec<u32>,
    /// `Ndx[k]`: coefficient of link k (a parallel link shares its first link's).
    pub ndx: Vec<u32>,
    /// `XLNZ[j]`: start of column j in `nzsub`/`lnz` (j = 1..=Njuncs+1).
    pub xlnz: Vec<u32>,
    /// `NZSUB[k]`: row of each non-zero, by column.
    pub nzsub: Vec<u32>,
    /// `LNZ[k]`: coefficient index of each non-zero.
    pub lnz: Vec<u32>,
}

/// Inputs of the set-up: network size and link ends (1-based node numbers).
pub(crate) struct Topology<'a> {
    pub nnodes: usize,
    pub njuncs: usize,
    /// Start node of link k-1 (1-based node index).
    pub n1: &'a [u32],
    /// End node of link k-1.
    pub n2: &'a [u32],
}

/// `createsparse()`. Returns the sparse structures and the adjacency lists
/// that `buildadjlists()` leaves behind.
pub(crate) fn createsparse(t: &Topology<'_>) -> (Sparse, AdjLists) {
    let nn = t.nnodes;
    let nl = t.n1.len();
    let nj = t.njuncs;
    let mut order = vec![0i32; nn + 1];
    let mut row = vec![0i32; nn + 1];
    let mut ndx = vec![0i32; nl + 1];

    // localadjlists(): adjacency lists, with parallel links marked (node 0)
    let mut adj = AdjLists::new(nn, 4 * nl);
    for k in 1..=nl {
        let i = t.n1[k - 1] as usize;
        let j = t.n2[k - 1] as usize;
        // paralink(): first item of i's list that already leads to j
        let mut pmark = false;
        ndx[k] = k as i32;
        for e in adj.iter(i) {
            if adj.node[e] == j as i32 {
                ndx[k] = adj.link[e];
                pmark = true;
                break;
            }
        }
        adj.push_front(i, if pmark { 0 } else { j as i32 }, k as i32);
        adj.push_front(j, if pmark { 0 } else { i as i32 }, k as i32);
    }
    // xparalinks(): drop the marked items
    for i in 1..=nn {
        let mut prev = NIL;
        let mut cur = adj.head[i];
        while cur != NIL {
            let nxt = adj.next[cur as usize];
            if adj.node[cur as usize] == 0 {
                if prev == NIL {
                    adj.head[i] = nxt;
                } else {
                    adj.next[prev as usize] = nxt;
                }
            } else {
                prev = cur;
            }
            cur = nxt;
        }
    }

    // reordernodes(): minimum-degree ordering of the junctions
    for k in 1..=nn {
        row[k] = k as i32;
        order[k] = k as i32;
    }
    {
        let mut adjncy = vec![0i32; 2 * nl + 1];
        let mut xadj = vec![0i32; nj + 2];
        let mut dhead = vec![0i32; nj + 1];
        let mut qsize = vec![0i32; nj + 1];
        let mut llist = vec![0i32; nj + 1];
        let mut marker = vec![0i32; nj + 1];
        xadj[1] = 1;
        let mut m = 1usize;
        for k in 1..=nj {
            for e in adj.iter(k) {
                let knode = adj.node[e];
                if knode > 0 && knode as usize <= nj {
                    adjncy[m] = knode;
                    m += 1;
                }
            }
            xadj[k + 1] = m as i32;
        }
        genmmd(
            nj as i32,
            &xadj,
            &mut adjncy,
            &mut row,
            &mut order,
            -1,
            &mut dhead,
            &mut qsize,
            &mut llist,
            &mut marker,
            i32::MAX,
        );
    }

    // factorize(): symbolic factorisation, adding fill-in to the lists.
    // EPANET tests `linked(inode, jnode)` by scanning inode's list for each
    // candidate. Here inode's neighbours are stamped in `mark` once per
    // inode, and every neighbour added meanwhile is stamped too: the same
    // membership test (so identical results), without the repeated scans.
    let mut ncoeffs = nl as i32;
    {
        let mut degree = vec![0i32; nn + 1];
        for k in 1..=nj {
            degree[k] = adj.iter(k).filter(|&e| adj.node[e] > 0).count() as i32;
        }
        let mut mark = vec![0u32; nn + 1];
        let mut stamp = 0u32;
        for k in 1..=nj {
            let knode = order[k] as usize;
            // growlist(knode)
            let mut a = adj.head[knode];
            while a != NIL {
                let node = adj.node[a as usize];
                if node > 0 && degree[node as usize] > 0 {
                    degree[node as usize] -= 1;
                    // newlink(alink): connect `node` with every later active
                    // neighbour of knode
                    let inode = node as usize;
                    stamp += 1;
                    let mut e = adj.head[inode];
                    while e != NIL {
                        let nb = adj.node[e as usize];
                        if nb > 0 {
                            mark[nb as usize] = stamp;
                        }
                        e = adj.next[e as usize];
                    }
                    let mut b = adj.next[a as usize];
                    while b != NIL {
                        let jnode = adj.node[b as usize];
                        if jnode > 0 && degree[jnode as usize] > 0 && mark[jnode as usize] != stamp {
                            ncoeffs += 1;
                            adj.push_front(inode, jnode, ncoeffs);
                            adj.push_front(jnode as usize, inode as i32, ncoeffs);
                            mark[jnode as usize] = stamp; // now linked(inode, jnode)
                            degree[inode] += 1;
                            degree[jnode as usize] += 1;
                        }
                        b = adj.next[b as usize];
                    }
                }
                a = adj.next[a as usize];
            }
            degree[knode] = 0;
        }
    }

    // storesparse(n = Njuncs)
    let nc = ncoeffs as usize;
    let mut xlnz = vec![0i32; nj + 2];
    let mut nzsub = vec![0i32; nc + 2];
    let mut lnz = vec![0i32; nc + 2];
    let mut k = 0usize;
    xlnz[1] = 1;
    for i in 1..=nj {
        let mut m = 0;
        let ii = order[i] as usize;
        for e in adj.iter(ii) {
            if adj.node[e] == 0 {
                continue;
            }
            let j = row[adj.node[e] as usize];
            let l = adj.link[e];
            if j > i as i32 && j <= nj as i32 {
                m += 1;
                k += 1;
                nzsub[k] = j;
                lnz[k] = l;
            }
        }
        xlnz[i + 1] = xlnz[i] + m;
    }

    // sortsparse(): two transposes sort each column's rows
    {
        let n = nj;
        let mut xlnzt = vec![0i32; n + 2];
        let mut nzsubt = vec![0i32; nc + 2];
        let mut lnzt = vec![0i32; nc + 2];
        let mut nzt = vec![0i32; n + 2];
        for i in 1..=n {
            for kk in xlnz[i]..xlnz[i + 1] {
                nzt[nzsub[kk as usize] as usize] += 1;
            }
        }
        xlnzt[1] = 1;
        for i in 1..=n {
            xlnzt[i + 1] = xlnzt[i] + nzt[i];
        }
        transpose(n, &xlnz, &nzsub, &lnz, &xlnzt, &mut nzsubt, &mut lnzt, &mut nzt);
        transpose(n, &xlnzt, &nzsubt, &lnzt, &xlnz, &mut nzsub, &mut lnz, &mut nzt);
    }

    // buildadjlists(): fresh lists from the links (parallel links included)
    let mut fin = AdjLists::new(nn, 2 * nl);
    for k in 1..=nl {
        let i = t.n1[k - 1] as usize;
        let j = t.n2[k - 1] as usize;
        fin.push_front(i, j as i32, k as i32);
        fin.push_front(j, i as i32, k as i32);
    }

    let u = |v: Vec<i32>| v.into_iter().map(|x| x as u32).collect::<Vec<u32>>();
    let s =
        Sparse { ncoeffs: nc, order: u(order), row: u(row), ndx: u(ndx), xlnz: u(xlnz), nzsub: u(nzsub), lnz: u(lnz) };
    (s, fin)
}

/// `transpose()`.
#[allow(clippy::too_many_arguments)]
fn transpose(
    n: usize,
    il: &[i32],
    jl: &[i32],
    xl: &[i32],
    ilt: &[i32],
    jlt: &mut [i32],
    xlt: &mut [i32],
    nzt: &mut [i32],
) {
    for v in nzt.iter_mut().take(n + 1).skip(1) {
        *v = 0;
    }
    for i in 1..=n {
        for k in il[i]..il[i + 1] {
            let j = jl[k as usize] as usize;
            let kk = (ilt[j] + nzt[j]) as usize;
            jlt[kk] = i as i32;
            xlt[kk] = xl[k as usize];
            nzt[j] += 1;
        }
    }
}

/// Adjacency lists flattened in list order (CSR): `start` has `Nnodes + 1`
/// entries; nodes and links are 1-based as in EPANET.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Adjacency {
    /// Start of node i's entries (index i-1).
    pub start: Vec<u32>,
    /// Neighbour node, in EPANET's list order.
    pub node: Vec<u32>,
    /// Connecting link.
    pub link: Vec<u32>,
}

impl AdjLists {
    /// Flatten nodes 1..=nnodes.
    pub(crate) fn to_csr(&self, nnodes: usize) -> Adjacency {
        let mut a = Adjacency { start: Vec::with_capacity(nnodes + 1), node: vec![], link: vec![] };
        for i in 1..=nnodes {
            a.start.push(a.node.len() as u32);
            for e in self.iter(i) {
                a.node.push(self.node[e] as u32);
                a.link.push(self.link[e] as u32);
            }
        }
        a.start.push(a.node.len() as u32);
        a
    }
}
