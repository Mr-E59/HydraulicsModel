//! `linsolve()` (smatrix.c): numeric Cholesky factorisation and forward and
//! back substitution of `A·H = F`, in EPANET's loop order. Solves in place:
//! `aii`/`aij` receive the factor, `f` the solution. 1-based arrays.

// A literal port: index loops mirror the C loops index for index.
#![allow(clippy::needless_range_loop)]

use super::Workspace;
use crate::prepare::Sparse;

/// Returns 0, or the row (1-based) at which the matrix is not positive
/// definite (EPANET's ill-conditioning code).
pub(crate) fn linsolve(sp: &Sparse, w: &mut Workspace, n: usize) -> usize {
    let (lnz, xlnz, nzsub) = (&sp.lnz, &sp.xlnz, &sp.nzsub);
    let aii = &mut w.aii;
    let aij = &mut w.aij;
    let b = &mut w.f;
    let temp = &mut w.temp;
    let link = &mut w.link;
    let first = &mut w.first;
    temp[..=n].fill(0.0);
    link[..=n].fill(0);
    first[..=n].fill(0);

    // Numerical factorization of matrix A
    for j in 1..=n {
        let mut diagj = 0.0;
        let mut k = link[j] as usize;
        while k != 0 {
            let newk = link[k] as usize;
            let kfirst = first[k] as usize;
            let ljk = aij[lnz[kfirst] as usize];
            diagj += ljk * ljk;
            let istrt = kfirst + 1;
            let istop = xlnz[k + 1] as usize - 1;
            if istop >= istrt {
                first[k] = istrt as u32;
                let isub = nzsub[istrt] as usize;
                link[k] = link[isub];
                link[isub] = k as u32;
                for i in istrt..=istop {
                    let isub = nzsub[i] as usize;
                    temp[isub] += aij[lnz[i] as usize] * ljk;
                }
            }
            k = newk;
        }
        diagj = aii[j] - diagj;
        if diagj <= 0.0 {
            return j;
        }
        diagj = diagj.sqrt();
        aii[j] = diagj;
        let istrt = xlnz[j] as usize;
        let istop = xlnz[j + 1] as usize - 1;
        if istop >= istrt {
            first[j] = istrt as u32;
            let isub = nzsub[istrt] as usize;
            link[j] = link[isub];
            link[isub] = j as u32;
            for i in istrt..=istop {
                let isub = nzsub[i] as usize;
                let bj = (aij[lnz[i] as usize] - temp[isub]) / diagj;
                aij[lnz[i] as usize] = bj;
                temp[isub] = 0.0;
            }
        }
    }

    // Forward substitution
    for j in 1..=n {
        let bj = b[j] / aii[j];
        b[j] = bj;
        let istrt = xlnz[j] as usize;
        let istop = xlnz[j + 1] as usize - 1;
        if istop >= istrt {
            for i in istrt..=istop {
                let isub = nzsub[i] as usize;
                b[isub] -= aij[lnz[i] as usize] * bj;
            }
        }
    }

    // Backward substitution
    for j in (1..=n).rev() {
        let mut bj = b[j];
        let istrt = xlnz[j] as usize;
        let istop = xlnz[j + 1] as usize - 1;
        if istop >= istrt {
            for i in istrt..=istop {
                let isub = nzsub[i] as usize;
                bj -= aij[lnz[i] as usize] * b[isub];
            }
        }
        b[j] = bj / aii[j];
    }
    0
}
