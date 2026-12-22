//! Multiple minimum degree ordering: a literal port of EPANET's `genmmd.c`
//! (f2c-translated Fortran, George & Liu). Ties decide the ordering, and the
//! ordering decides the matrix and so the floating-point results, so this
//! keeps the original control flow: each `goto` label is a state of a
//! `loop { match .. }`, arrays are 1-based (`[0]` unused) and hold `i32`
//! exactly as in C.
//!
//! The M3 gate checks the result against EPANET's `Order` and `Row`
//! arrays on every corpus network.

// A literal port: index loops mirror the C loops index for index.
#![allow(clippy::needless_range_loop)]

/// `genmmd(neqns, xadj, adjncy, invp, perm, delta, dhead, qsize, llist,
/// marker, maxint, nofsub)`. All arrays 1-based as in the C call.
#[allow(clippy::too_many_arguments)]
pub(crate) fn genmmd(
    neqns: i32,
    xadj: &[i32],
    adjncy: &mut [i32],
    invp: &mut [i32],
    perm: &mut [i32],
    delta: i32,
    dhead: &mut [i32],
    qsize: &mut [i32],
    llist: &mut [i32],
    marker: &mut [i32],
    maxint: i32,
) -> i32 {
    #[derive(Clone, Copy)]
    enum L {
        L100,
        L200,
        L300,
        L400,
        L500,
        L600,
        L800,
        L900,
        L1000,
    }
    let mut nofsub = 0i32;
    if neqns <= 0 {
        return nofsub;
    }
    mmdint(neqns, xadj, dhead, invp, perm, qsize, llist, marker);
    let mut num = 1i32;
    let mut nextmd = dhead[1];
    let (mut mdeg, mut ehead, mut mdlmt, mut mdnode, mut tag) = (0i32, 0i32, 0i32, 0i32, 0i32);
    let mut l = L::L100;
    loop {
        match l {
            L::L100 => {
                if nextmd <= 0 {
                    l = L::L200;
                    continue;
                }
                mdnode = nextmd;
                nextmd = invp[mdnode as usize];
                marker[mdnode as usize] = maxint;
                invp[mdnode as usize] = -num;
                num += 1;
                l = L::L100;
            }
            L::L200 => {
                if num > neqns {
                    l = L::L1000;
                    continue;
                }
                tag = 1;
                dhead[1] = 0;
                mdeg = 2;
                l = L::L300;
            }
            L::L300 => {
                if dhead[mdeg as usize] > 0 {
                    l = L::L400;
                    continue;
                }
                mdeg += 1;
                l = L::L300;
            }
            L::L400 => {
                mdlmt = mdeg + delta;
                ehead = 0;
                l = L::L500;
            }
            L::L500 => {
                mdnode = dhead[mdeg as usize];
                if mdnode > 0 {
                    l = L::L600;
                    continue;
                }
                mdeg += 1;
                if mdeg > mdlmt {
                    l = L::L900;
                    continue;
                }
                l = L::L500;
            }
            L::L600 => {
                nextmd = invp[mdnode as usize];
                dhead[mdeg as usize] = nextmd;
                if nextmd > 0 {
                    perm[nextmd as usize] = -mdeg;
                }
                invp[mdnode as usize] = -num;
                nofsub = nofsub + mdeg + qsize[mdnode as usize] - 2;
                if num + qsize[mdnode as usize] > neqns {
                    l = L::L1000;
                    continue;
                }
                tag += 1;
                if tag < maxint {
                    l = L::L800;
                    continue;
                }
                tag = 1;
                for i in 1..=neqns as usize {
                    if marker[i] < maxint {
                        marker[i] = 0;
                    }
                }
                l = L::L800;
            }
            L::L800 => {
                mmdelm(mdnode, xadj, adjncy, dhead, invp, perm, qsize, llist, marker, maxint, tag);
                num += qsize[mdnode as usize];
                llist[mdnode as usize] = ehead;
                ehead = mdnode;
                if delta >= 0 {
                    l = L::L500;
                    continue;
                }
                l = L::L900;
            }
            L::L900 => {
                if num > neqns {
                    l = L::L1000;
                    continue;
                }
                mmdupd(
                    ehead, neqns, xadj, adjncy, delta, &mut mdeg, dhead, invp, perm, qsize, llist, marker, maxint,
                    &mut tag,
                );
                l = L::L300;
            }
            L::L1000 => {
                mmdnum(neqns, perm, invp, qsize);
                return nofsub;
            }
        }
    }
}

/// `mmdint_`: initialisation.
#[allow(clippy::too_many_arguments)]
fn mmdint(
    neqns: i32,
    xadj: &[i32],
    dhead: &mut [i32],
    dforw: &mut [i32],
    dbakw: &mut [i32],
    qsize: &mut [i32],
    llist: &mut [i32],
    marker: &mut [i32],
) {
    for node in 1..=neqns as usize {
        dhead[node] = 0;
        qsize[node] = 1;
        marker[node] = 0;
        llist[node] = 0;
    }
    for node in 1..=neqns as usize {
        let ndeg = xadj[node + 1] - xadj[node] + 1;
        let fnode = dhead[ndeg as usize];
        dforw[node] = fnode;
        dhead[ndeg as usize] = node as i32;
        if fnode > 0 {
            dbakw[fnode as usize] = node as i32;
        }
        dbakw[node] = -ndeg;
    }
}

/// `mmdelm_`: eliminate `mdnode` and update the quotient graph.
#[allow(clippy::too_many_arguments)]
fn mmdelm(
    mdnode: i32,
    xadj: &[i32],
    adjncy: &mut [i32],
    dhead: &mut [i32],
    dforw: &mut [i32],
    dbakw: &mut [i32],
    qsize: &mut [i32],
    llist: &mut [i32],
    marker: &mut [i32],
    maxint: i32,
    tag: i32,
) {
    let x = |i: i32| xadj[i as usize];
    let md = mdnode as usize;
    marker[md] = tag;
    let istrt = x(mdnode);
    let istop = x(mdnode + 1) - 1;
    let mut elmnt = 0i32;
    let mut rloc = istrt;
    let mut rlmt = istop;
    // for i in istrt..=istop, with "goto L300" leaving the loop
    let mut i = istrt;
    while i <= istop {
        let nabor = adjncy[i as usize];
        if nabor == 0 {
            break; // L300
        }
        if marker[nabor as usize] < tag {
            marker[nabor as usize] = tag;
            if dforw[nabor as usize] < 0 {
                // L100
                llist[nabor as usize] = elmnt;
                elmnt = nabor;
            } else {
                adjncy[rloc as usize] = nabor;
                rloc += 1;
            }
        }
        i += 1; // L200
    }
    // L300
    while elmnt > 0 {
        adjncy[rlmt as usize] = -elmnt;
        let mut link = elmnt;
        // L400: walk the element's list, following negative links
        'l400: loop {
            let jstrt = x(link);
            let jstop = x(link + 1) - 1;
            let mut j = jstrt;
            while j <= jstop {
                let node = adjncy[j as usize];
                link = -node;
                if node < 0 {
                    continue 'l400;
                } else if node == 0 {
                    break 'l400; // L900
                }
                // L500
                if !(marker[node as usize] >= tag || dforw[node as usize] < 0) {
                    marker[node as usize] = tag;
                    // L600
                    while rloc >= rlmt {
                        let lk = -adjncy[rlmt as usize];
                        rloc = x(lk);
                        rlmt = x(lk + 1) - 1;
                    }
                    // L700
                    adjncy[rloc as usize] = node;
                    rloc += 1;
                }
                j += 1; // L800
            }
            break 'l400; // loop ran to its end: falls through to L900
        }
        // L900
        elmnt = llist[elmnt as usize];
    }
    // L1000
    if rloc <= rlmt {
        adjncy[rloc as usize] = 0;
    }
    let mut link = mdnode;
    'l1100: loop {
        let istrt = x(link);
        let istop = x(link + 1) - 1;
        let mut i = istrt;
        while i <= istop {
            let rnode = adjncy[i as usize];
            link = -rnode;
            if rnode < 0 {
                continue 'l1100;
            } else if rnode == 0 {
                return; // L1800
            }
            let rn = rnode as usize;
            // L1200
            let pvnode = dbakw[rn];
            if !(pvnode == 0 || pvnode == -maxint) {
                let nxnode = dforw[rn];
                if nxnode > 0 {
                    dbakw[nxnode as usize] = pvnode;
                }
                if pvnode > 0 {
                    dforw[pvnode as usize] = nxnode;
                }
                let npv = -pvnode;
                if pvnode < 0 {
                    dhead[npv as usize] = nxnode;
                }
            }
            // L1300
            let jstrt = x(rnode);
            let jstop = x(rnode + 1) - 1;
            let mut xqnbr = jstrt;
            let mut j = jstrt;
            while j <= jstop {
                let nabor = adjncy[j as usize];
                if nabor == 0 {
                    break; // L1500
                }
                if marker[nabor as usize] < tag {
                    adjncy[xqnbr as usize] = nabor;
                    xqnbr += 1;
                }
                j += 1; // L1400
            }
            // L1500
            let nqnbrs = xqnbr - jstrt;
            if nqnbrs > 0 {
                // L1600
                dforw[rn] = nqnbrs + 1;
                dbakw[rn] = 0;
                adjncy[xqnbr as usize] = mdnode;
                xqnbr += 1;
                if xqnbr <= jstop {
                    adjncy[xqnbr as usize] = 0;
                }
            } else {
                qsize[md] += qsize[rn];
                qsize[rn] = 0;
                marker[rn] = maxint;
                dforw[rn] = -mdnode;
                dbakw[rn] = -maxint;
            }
            i += 1; // L1700
        }
        return; // loop ran to its end: L1800
    }
}

/// `mmdupd_`: update the degrees of the nodes adjacent to eliminated ones.
#[allow(clippy::too_many_arguments)]
fn mmdupd(
    ehead: i32,
    neqns: i32,
    xadj: &[i32],
    adjncy: &mut [i32],
    delta: i32,
    mdeg: &mut i32,
    dhead: &mut [i32],
    dforw: &mut [i32],
    dbakw: &mut [i32],
    qsize: &mut [i32],
    llist: &mut [i32],
    marker: &mut [i32],
    maxint: i32,
    tag: &mut i32,
) {
    #[derive(Clone, Copy, PartialEq)]
    enum L {
        L100,
        L300,
        L400,
        L800,
        L900,
        L1000,
        L1500,
        L1600,
        L2100,
        L2200,
        L2300,
    }
    let x = |i: i32| xadj[i as usize];
    let mdeg0 = *mdeg + delta;
    let mut elmnt = ehead;
    let (mut mtag, mut q2head, mut qxhead, mut deg0, mut link) = (0i32, 0i32, 0i32, 0i32, 0i32);
    let (mut enode, mut iq2, mut deg) = (0i32, 0i32, 0i32);
    let mut l = L::L100;
    loop {
        match l {
            L::L100 => {
                if elmnt <= 0 {
                    return;
                }
                mtag = *tag + mdeg0;
                if mtag < maxint {
                    l = L::L300;
                    continue;
                }
                *tag = 1;
                for i in 1..=neqns as usize {
                    if marker[i] < maxint {
                        marker[i] = 0;
                    }
                }
                mtag = *tag + mdeg0;
                l = L::L300;
            }
            L::L300 => {
                q2head = 0;
                qxhead = 0;
                deg0 = 0;
                link = elmnt;
                l = L::L400;
            }
            L::L400 => {
                let istrt = x(link);
                let istop = x(link + 1) - 1;
                let mut i = istrt;
                l = L::L800; // loop end falls through to L800
                while i <= istop {
                    let en = adjncy[i as usize];
                    enode = en;
                    link = -en;
                    if en < 0 {
                        l = L::L400;
                        break;
                    } else if en == 0 {
                        l = L::L800;
                        break;
                    }
                    let e = en as usize;
                    // L500
                    if qsize[e] != 0 {
                        deg0 += qsize[e];
                        marker[e] = mtag;
                        if dbakw[e] == 0 {
                            if dforw[e] == 2 {
                                // L600
                                llist[e] = q2head;
                                q2head = en;
                            } else {
                                llist[e] = qxhead;
                                qxhead = en;
                            }
                        }
                    }
                    i += 1; // L700
                }
            }
            L::L800 => {
                enode = q2head;
                iq2 = 1;
                l = L::L900;
            }
            L::L900 => {
                if enode <= 0 {
                    l = L::L1500;
                    continue;
                }
                if dbakw[enode as usize] != 0 {
                    l = L::L2200;
                    continue;
                }
                *tag += 1;
                deg = deg0;
                let istrt = x(enode);
                let mut nabor = adjncy[istrt as usize];
                if nabor == elmnt {
                    nabor = adjncy[(istrt + 1) as usize];
                }
                link = nabor;
                if dforw[nabor as usize] < 0 {
                    l = L::L1000;
                    continue;
                }
                deg += qsize[nabor as usize];
                l = L::L2100;
            }
            L::L1000 => {
                let istrt = x(link);
                let istop = x(link + 1) - 1;
                let mut i = istrt;
                l = L::L2100; // loop end: goto L2100
                while i <= istop {
                    let node = adjncy[i as usize];
                    link = -node;
                    if node != enode {
                        if node < 0 {
                            l = L::L1000;
                            break;
                        } else if node == 0 {
                            l = L::L2100;
                            break;
                        }
                        let nd = node as usize;
                        // L1100
                        if qsize[nd] != 0 {
                            if marker[nd] < *tag {
                                marker[nd] = *tag;
                                deg += qsize[nd];
                            } else if dbakw[nd] == 0 {
                                // L1200
                                if dforw[nd] == 2 {
                                    qsize[enode as usize] += qsize[nd];
                                    qsize[nd] = 0;
                                    marker[nd] = maxint;
                                    dforw[nd] = -enode;
                                    dbakw[nd] = -maxint;
                                } else if dbakw[nd] == 0 {
                                    // L1300
                                    dbakw[nd] = -maxint;
                                }
                            }
                        }
                    }
                    i += 1; // L1400
                }
            }
            L::L1500 => {
                enode = qxhead;
                iq2 = 0;
                l = L::L1600;
            }
            L::L1600 => {
                if enode <= 0 {
                    l = L::L2300;
                    continue;
                }
                if dbakw[enode as usize] != 0 {
                    l = L::L2200;
                    continue;
                }
                *tag += 1;
                deg = deg0;
                let istrt = x(enode);
                let istop = x(enode + 1) - 1;
                let mut i = istrt;
                while i <= istop {
                    let nabor = adjncy[i as usize];
                    if nabor == 0 {
                        break; // L2100
                    }
                    let nb = nabor as usize;
                    if marker[nb] < *tag {
                        marker[nb] = *tag;
                        link = nabor;
                        if dforw[nb] < 0 {
                            // L1700
                            'l1700: loop {
                                let jstrt = x(link);
                                let jstop = x(link + 1) - 1;
                                let mut j = jstrt;
                                while j <= jstop {
                                    let node = adjncy[j as usize];
                                    link = -node;
                                    if node < 0 {
                                        continue 'l1700;
                                    } else if node == 0 {
                                        break 'l1700; // L2000
                                    }
                                    // L1800
                                    let nd = node as usize;
                                    if marker[nd] < *tag {
                                        marker[nd] = *tag;
                                        deg += qsize[nd];
                                    }
                                    j += 1; // L1900
                                }
                                break 'l1700;
                            }
                        } else {
                            deg += qsize[nb];
                        }
                    }
                    i += 1; // L2000
                }
                l = L::L2100;
            }
            L::L2100 => {
                deg = deg - qsize[enode as usize] + 1;
                let fnode = dhead[deg as usize];
                dforw[enode as usize] = fnode;
                dbakw[enode as usize] = -deg;
                if fnode > 0 {
                    dbakw[fnode as usize] = enode;
                }
                dhead[deg as usize] = enode;
                if deg < *mdeg {
                    *mdeg = deg;
                }
                l = L::L2200;
            }
            L::L2200 => {
                enode = llist[enode as usize];
                l = if iq2 == 1 { L::L900 } else { L::L1600 };
            }
            L::L2300 => {
                *tag = mtag;
                elmnt = llist[elmnt as usize];
                l = L::L100;
            }
        }
    }
}

/// `mmdnum_`: final numbering.
fn mmdnum(neqns: i32, perm: &mut [i32], invp: &mut [i32], qsize: &[i32]) {
    let n = neqns as usize;
    for node in 1..=n {
        let nqsize = qsize[node];
        if nqsize <= 0 {
            perm[node] = invp[node];
        }
        if nqsize > 0 {
            perm[node] = -invp[node];
        }
    }
    for node in 1..=n {
        if perm[node] > 0 {
            continue; // L500
        }
        let mut father = node as i32;
        // L200
        while perm[father as usize] <= 0 {
            father = -perm[father as usize];
        }
        // L300
        let root = father;
        let num = perm[root as usize] + 1;
        invp[node] = -num;
        perm[root as usize] = num;
        father = node as i32;
        // L400
        loop {
            let nextf = -perm[father as usize];
            if nextf <= 0 {
                break;
            }
            perm[father as usize] = -root;
            father = nextf;
        }
    }
    for node in 1..=n {
        let num = -invp[node];
        invp[node] = num;
        perm[num as usize] = node as i32;
    }
}
