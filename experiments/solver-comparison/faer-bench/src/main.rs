use faer::prelude::*; use faer::sparse::*; use faer::{Par, Side}; use std::time::Instant;
fn rd(b:&[u8],o:&mut usize)->[u8;8]{let r=b[*o..*o+8].try_into().unwrap();*o+=8;r}
fn main(){ for f in std::env::args().skip(1){ let b=std::fs::read(&f).unwrap(); let mut o=0; let n=u64::from_le_bytes(rd(&b,&mut o)) as usize; let m=u64::from_le_bytes(rd(&b,&mut o)) as usize;
 let t:Vec<_>=(0..m).map(|_|{let i=u64::from_le_bytes(rd(&b,&mut o)) as usize;let j=u64::from_le_bytes(rd(&b,&mut o)) as usize;let v=f64::from_le_bytes(rd(&b,&mut o));Triplet::new(i,j,v)}).collect();
 let rhs=Mat::from_fn(n,1,|_,_|f64::from_le_bytes(rd(&b,&mut o)));
 let a=SparseColMat::<usize,f64>::try_new_from_triplets(n,n,&t).unwrap();
 let mut keep:Vec<Vec<u64>>=vec![];
 for th in [1usize,2]{ faer::set_global_parallelism(if th==1{Par::Seq}else{Par::rayon(th)});
  let t0=Instant::now(); let s=faer::sparse::linalg::solvers::SymbolicLlt::try_new(a.symbolic(),Side::Lower).unwrap(); let ts=t0.elapsed().as_secs_f64();
  let mut tf=vec![];let mut tv=vec![];let mut x=rhs.clone(); let reps=if n>20000{15}else{200};
  for _ in 0..reps{ let u=Instant::now(); let l=faer::sparse::linalg::solvers::Llt::try_new_with_symbolic(s.clone(),a.as_ref(),Side::Lower).unwrap(); tf.push(u.elapsed().as_secs_f64()); x=rhs.clone(); let u=Instant::now(); l.solve_in_place(x.as_mut()); tv.push(u.elapsed().as_secs_f64()); }
  tf.sort_by(f64::total_cmp);tv.sort_by(f64::total_cmp);
  keep.push((0..n).map(|i|x[(i,0)].to_bits()).collect());
  println!("{f} n {n} threads {th}: symbolic {:.1} ms factor {:.4} ms solve {:.4} ms (medians)",ts*1e3,tf[reps/2]*1e3,tv[reps/2]*1e3);}
 println!("   1 vs 2 threads bit-identical: {}",keep[0]==keep[1]); }}
