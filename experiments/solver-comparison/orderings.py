import numpy as np,sys,time,pymetis
from cvxopt import spmatrix,matrix,amd,cholmod
def load(f):
    b=open(f,'rb').read(); n,m=np.frombuffer(b,'<u8',2); a=np.frombuffer(b,np.dtype([('i','<u8'),('j','<u8'),('v','<f8')]),int(m),16); return int(n),a
def count(n,adj,perm):
    ip=np.empty(n,int); ip[perm]=np.arange(n)
    par=[-1]*n; anc=[-1]*n; cc=[0]*n; mark=[-1]*n
    for k in range(n):
        mark[k]=k
        for j in adj[perm[k]]:
            i=ip[j]
            if i<k:
                r=i
                while mark[r]!=k:
                    if par[r]==-1: par[r]=k
                    cc[r]+=1; mark[r]=k; r=par[r]
    c=np.array(cc,float); return int(c.sum()),(c*c+3*c).sum()
for f in sys.argv[1:]:
    n,a=load(f); adj=[[] for _ in range(n)]
    for i,j in zip(a['i'].tolist(),a['j'].tolist()):
        if i!=j: adj[i].append(j); adj[j].append(i)
    A=spmatrix(a['v'].tolist(),a['i'].tolist(),a['j'].tolist(),(n,n))
    p1=np.array(amd.order(A)).ravel(); p2=np.array(pymetis.nested_dissection(adj)[0])
    print(f,'AMD nnz %d flops %.3e'%count(n,adj,p1),'| METIS ND nnz %d flops %.3e'%count(n,adj,p2))
    for sn in (0,2):
        cholmod.options['supernodal']=sn; F=cholmod.symbolic(A); t=[]
        for _ in range(9): u=time.perf_counter(); cholmod.numeric(A,F); t.append(time.perf_counter()-u)
        print('   cholmod', 'supernodal' if sn else 'simplicial','factor %.3f ms'%(np.median(t)*1e3))
