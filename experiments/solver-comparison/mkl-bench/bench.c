
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdint.h>
#include <math.h>
#include <time.h>
#include <dlfcn.h>
static double now(){struct timespec t;clock_gettime(CLOCK_MONOTONIC,&t);return t.tv_sec+1e-9*t.tv_nsec;}
static int cd(const void*a,const void*b){double x=*(double*)a,y=*(double*)b;return (x>y)-(x<y);}
static uint64_t fnv(const double*x,int n){uint64_t h=1469598103934665603ull;for(int i=0;i<n;i++){uint64_t u;memcpy(&u,x+i,8);h=(h^u)*1099511628211ull;}return h;}
__attribute__((target("avx2"),optimize("O3,fp-contract=off"))) static void ourpow(int n,const double*x,double y,double*o){
 for(int i=0;i<n;i++){uint64_t b;memcpy(&b,x+i,8);int64_t off=b-0x3FE6A09E667F3BCDull;
 int64_t e=((uint64_t)(off+(int64_t)0x4000000000000000ll)>>52)-1024; uint64_t mb=b-((uint64_t)e<<52);double m;memcpy(&m,&mb,8);
 uint64_t eb=(uint64_t)e+0x4338000000000000ull;double ef;memcpy(&ef,&eb,8);ef-=6755399441055744.0;
 double s=(m-1)/(m+1),z=s*s,p=2./21;p=p*z+2./19;p=p*z+2./17;p=p*z+2./15;p=p*z+2./13;p=p*z+2./11;p=p*z+2./9;p=p*z+2./7;p=p*z+2./5;p=p*z+2./3;
 double ln=s*2+s*z*p,l2=ln*1.4426950408889634,t0=y*ef,t=t0+y*l2,k=(t+6755399441055744.0)-6755399441055744.0,r=((t0-k)+y*l2)*0.6931471805599453;
 double q=1./6227020800.;q=q*r+1./479001600.;q=q*r+1./39916800.;q=q*r+1./3628800.;q=q*r+1./362880.;q=q*r+1./40320.;q=q*r+1./5040.;q=q*r+1./720.;q=q*r+1./120.;q=q*r+1./24.;q=q*r+1./6.;q=q*r+.5;q=q*r+1;q=q*r+1;
 double kk=k+6755399441055744.0;uint64_t kb;memcpy(&kb,&kk,8);kb=(kb+1023)<<52;double sc;memcpy(&sc,&kb,8);o[i]=q*sc;}}
typedef void (*PF)(void*,int*,int*,int*,int*,int*,double*,int*,int*,int*,int*,int*,int*,double*,double*,int*);
typedef struct{int j;double v;}E; static int ce(const void*a,const void*b){return ((E*)a)->j-((E*)b)->j;}
int main(int c,char**v){void*h=dlopen(v[1],RTLD_NOW|RTLD_GLOBAL);if(!h){puts(dlerror());return 1;}
 PF P=(PF)dlsym(h,"pardiso_");if(!P)P=(PF)dlsym(h,"pardiso");void(*st)(int)=dlsym(h,"MKL_Set_Num_Threads");int th=atoi(v[2]);st(th);
 if(!strcmp(v[3],"pow")){int n=atoi(v[4]);double*x=aligned_alloc(64,8*n+64),*y=aligned_alloc(64,8*n+64),*o=aligned_alloc(64,8*n+64),*g=malloc(8*n);srand(1);for(int i=0;i<n;i++){x[i]=pow(10,-6+8.0*rand()/RAND_MAX);y[i]=.852;}
  void(*vp)(const int*,const double*,const double*,double*,const int64_t*)=dlsym(h,"vmdpow_");if(!vp)vp=dlsym(h,"vmdpow");
  for(int w=0;w<5;w++){double t[401];int64_t md=w==1?2:w==2?1:3;for(int r=0;r<401;r++){double u=now();if(w==0)for(int i=0;i<n;i++)g[i]=pow(x[i],.852);else if(w<4)vp(&n,x,y,o,&md);else ourpow(n,x,.852,o);t[r]=now()-u;}qsort(t,401,8,cd);double e=0;if(w)for(int i=0;i<n;i++){double d=fabs(o[i]/g[i]-1);if(d>e)e=d;}
   printf("%s %.2f %.1e %016lx\n",w==0?"glibc":w==1?"mkl_HA":w==2?"mkl_LA":w==3?"mkl_EP":"ours",t[200]/n*1e9,e,(unsigned long)fnv(w?o:g,n));}return 0;}
 FILE*f=fopen(v[3],"rb");uint64_t N,M;fread(&N,8,1,f);fread(&M,8,1,f);int n=N;struct{uint64_t i,j;double v;}*T=malloc(24*M);fread(T,24,M,f);for(uint64_t k=0;k<M;k++)if(T[k].i>T[k].j){uint64_t z=T[k].i;T[k].i=T[k].j;T[k].j=z;}double*b=malloc(8*n),*x=malloc(8*n);fread(b,8,n,f);
 int*ia=calloc(n+2,4);char*u=calloc(M,1);int nz=0;for(uint64_t k=0;k<M;k++)if(T[k].j>=T[k].i){ia[T[k].i+1]++;nz++;}for(int i=0;i<n;i++)ia[i+1]+=ia[i];int*p=malloc(4*(n+1));memcpy(p,ia,4*(n+1));E*e=malloc(nz*sizeof(E));for(uint64_t k=0;k<M;k++)if(T[k].j>=T[k].i){e[p[T[k].i]].j=T[k].j+1;e[p[T[k].i]++].v=T[k].v;}
 int*ja=malloc(4*nz);double*a=malloc(8*nz);for(int i=0;i<n;i++){qsort(e+ia[i],ia[i+1]-ia[i],sizeof(E),ce);}for(int k=0;k<nz;k++){ja[k]=e[k].j;a[k]=e[k].v;}for(int i=0;i<=n;i++)ia[i]++;
 int ord=atoi(v[4]);void*pt[64]={0};int ip[64]={0},mx=1,mt=2,ph,nr=1,ms=0,er=0;int*pm=calloc(n,4);
 ip[0]=1;ip[1]=ord;ip[7]=0;ip[9]=8;ip[17]=-1;ip[23]=0;ip[26]=0; int refine=0;
 double t0=now();ph=11;P(pt,&mx,&mx,&mt,&ph,&n,a,ia,ja,pm,&nr,ip,&ms,b,x,&er);double ts=now()-t0;if(er){printf("ERR sym %d\n",er);return 1;}
 int R=n>20000?25:401;double tf[401],tv[401];for(int r=0;r<R;r++){ph=22;double q=now();P(pt,&mx,&mx,&mt,&ph,&n,a,ia,ja,pm,&nr,ip,&ms,b,x,&er);tf[r]=now()-q;if(er){printf("ERR fac %d row %d\n",er,ip[29]);return 1;}ph=33;q=now();P(pt,&mx,&mx,&mt,&ph,&n,a,ia,ja,pm,&nr,ip,&ms,b,x,&er);tv[r]=now()-q;}
 qsort(tf,R,8,cd);qsort(tv,R,8,cd);double*rr=malloc(8*n);memcpy(rr,b,8*n);for(int i=0;i<n;i++)for(int k=ia[i]-1;k<ia[i+1]-1;k++){int j=ja[k]-1;rr[i]-=a[k]*x[j];if(j!=i)rr[j]-=a[k]*x[i];}double rm=0,bm=0;for(int i=0;i<n;i++){rm=fmax(rm,fabs(rr[i]));bm=fmax(bm,fabs(b[i]));}
 printf("%.2f %.2f %.2f %d %016lx %.1e %d\n",ts*1e3,tf[R/2]*1e6,tv[R/2]*1e6,ip[17],(unsigned long)fnv(x,n),rm/bm,ip[6]);return 0;}
