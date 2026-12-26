"""Whole Cargo command diagnostics for a generated, executable integer workload. Work only in a fresh scratch directory."""
import collections, hashlib, json, os, pathlib, re, subprocess, sys, time

root=pathlib.Path(__file__).resolve().parent
sdk=pathlib.Path(os.environ["SDK"])
toolchains={"rust":sdk,"lustr":root/"pkg/toolchain"}
out=root/("mix-"+sys.argv[1])
out.mkdir()
def source(n,count,kind):
    fns=[f"fn calc{i}(x: u64) -> u64 {{ x ^ {n if i==count//2 else i+1000} }}" for i in range(count)]
    calls=[f"    let x = calc{i}(x);" for i in range(count)]
    if kind=="plain":
        body=["fn main() {","    let x = 0u64;"]+calls+['    println!("{}", x);',"}"]
    else:
        body=["async fn compute() -> u64 {","    let x = std::future::ready(0u64).await;"]+calls+["    x","}", """
fn main() {
    use std::{future::Future, pin::pin, task::{Context, Poll, Waker}};
    let mut task = pin!(compute());
    let mut context = Context::from_waker(Waker::noop());
    let Poll::Ready(value) = task.as_mut().poll(&mut context) else { unreachable!() };
    println!("{value}");
}"""]
    return ('\n'.join(fns+body)+'\n').encode()

def profile(kind,count,debug,op,rounds):
    work=out/f"{kind}-{count}-{debug}-{op}"
    (work/"src").mkdir(parents=True)
    (work/"Cargo.toml").write_text('[package]\nname="edit_case"\nversion="0.1.0"\nedition="2024"\n')
    path=work/"src/main.rs"
    path.write_bytes(source(1400,count,kind))
    env0=dict(os.environ,CARGO_HOME=str(root/"cargohome"),CARGO_INCREMENTAL="1")
    for k in list(env0):
        if k.startswith(('CARGO_PROFILE_', 'CARGO_BUILD_', 'CARGO_ENCODED_', 'CARGO_TARGET_')) or k in ('LD_LIBRARY_PATH','RUSTC_WRAPPER','RUSTC_WORKSPACE_WRAPPER','RUSTFLAGS','RUSTC_BOOTSTRAP','LUST_NO_CACHE','LUST_NO_DAEMON'):
            del env0[k]
    if debug!="dev": env0["CARGO_PROFILE_DEV_DEBUG"]=debug
    subprocess.run([sdk/"bin/cargo","generate-lockfile","--offline"],env=env0,cwd=work,check=True)
    entries=[('first',-1,1400),('noop',-1,1400)]
    entries+=[('body',i,1401+i) for i in range(rounds)]
    entries+=[('wider',-1,14071),('invalid',-1,'true'),('repair',-1,1567)]
    for step,i,n in entries:
        data=source(n,count,kind)
        if path.read_bytes()!=data:path.write_bytes(data)
        for name in (["rust","lustr"] if i%2==0 else ["lustr","rust"]):
            tc=toolchains[name]
            dest=work/name
            dest.mkdir(exist_ok=True)
            trace=dest/"trace"
            trace.touch()
            env=dict(env0,PATH=str(tc/"bin")+":"+env0["PATH"],CARGO_TARGET_DIR=str(dest/"target"),RUSTC=str(tc/"bin/rustc"),RUSTDOC=str(tc/"bin/rustdoc"),LUST_CACHE_DIR=str(dest/"cache"),LUST_DAEMON_SOCKET=str(dest/"s"),LUST_DAEMON_IDLE="12",LUSTR_TRACE_PATH=str(trace))
            argv=[str(tc/"bin/cargo"),op,"--frozen","-j2","--message-format=json"]
            mark=trace.stat().st_size
            start=time.monotonic_ns()
            result=subprocess.run(argv,cwd=work,env=env,capture_output=True,timeout=90)
            elapsed=time.monotonic_ns()-start
            traces=[json.loads(line) for line in trace.read_bytes()[mark:].splitlines()]
            events=[json.loads(line) for line in result.stdout.splitlines() if line.startswith(b'{')]
            artifacts=[e for e in events if e['reason']=='compiler-artifact']
            symbols=value=None
            if op=='build' and result.returncode==0:
                exe=dest/'target/debug/edit_case'
                value=int(subprocess.check_output([exe],timeout=3))
                expected=0
                for idx in range(count): expected ^= n if idx==count//2 else idx+1000
                assert value==expected,(value,expected)
                symbols=len(re.findall(rb'\bf_[0-9A-Fa-f]{16}$',subprocess.check_output(['nm',exe]),re.M))
            rec=dict(engine=name,kind=kind,count=count,debug=debug,operation=op,phase=step,pair=i,parameter=n,elapsed_ns=elapsed,status=result.returncode,value=value,native_symbols=symbols,source_sha256=hashlib.sha256(data).hexdigest(),trace=collections.Counter(x['engine']+'/'+x['entry'] for x in traces),fresh=[a['fresh'] for a in artifacts])
            print(json.dumps(rec),flush=True)
            if result.returncode!=(101 if step=='invalid' else 0) or (step=='invalid' and b'bool' not in result.stdout+result.stderr):
                (dest/'failure.stdout').write_bytes(result.stdout)
                (dest/'failure.stderr').write_bytes(result.stderr)
                print((work,name,step,result.stderr[:250]),file=sys.stderr)
                raise RuntimeError(f'unexpected Cargo result for {kind}/{count}/{op}/{name}/{step}')
            if step!='invalid': assert rec['fresh']==[step=='noop'],rec
for variant in sys.argv[3:]:
    kind,count,debug=variant.split('/')
    for op in ['check','build']:
        profile(kind,int(count),debug,op,int(sys.argv[2]))
