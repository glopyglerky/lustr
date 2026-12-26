"""Direct entry diagnostic. No Cargo graph. The source is generated and has 512 called integer helpers."""
import hashlib,itertools,json,os,pathlib,subprocess,sys,time
root=pathlib.Path(__file__).resolve().parent
sdk=pathlib.Path(os.environ["SDK"])
pristine=pathlib.Path(os.environ["PRISTINE"])
out=root/("subset-"+sys.argv[1])
out.mkdir()
executables={"lust":pristine/"bin/lust","lustr":root/"pkg/toolchain/bin/lustr","rust":sdk/"bin/rustc"}
orders=list(itertools.permutations(executables))
rounds=int(sys.argv[2])
if rounds < 60 or rounds%len(orders): raise ValueError('use at least ten complete permutation cycles')
cycles=rounds//len(orders)
# Paired blocks, each containing all six compiler orders. Each operation has
# independent cache, compiler session and artifacts. Resample complete blocks.
import random, statistics
def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()
for file,sha in [
    (pristine/"bin/lust","971b6d4d0fc8db388c7731b4dafae7f90e9cb476314baf0a9580f5ff9a29e64e"),
    (pristine/"bin/lust-core","5136e730cb16a4c92b3475610adbe19429558c2d72210296bbc22814bdd842e3"),
    (sdk/"bin/rustc","ca9d833d09469a534ca1449e71ca9961608409cdb257df96cf8035338fac28de")]:
    if digest(file)!=sha: raise ValueError(file)
samples=[]
def summary():
    estimates={}
    for op,phase in itertools.product(("check","build"),("body","noop")):
        rng=random.Random(20261226)
        rows=[r for r in samples if r["operation"]==op and r["phase"]==phase]
        assert len(rows)==rounds*len(executables)
        by_name={name:[r["elapsed_ns"]/1e6 for r in rows if r["engine"]==name] for name in executables}
        for i in range(rounds):
            triple=[r for r in rows if r["pair"]==i]
            assert {r["engine"] for r in triple}==set(executables) and len({(r["value"],r["source_sha256"]) for r in triple})==1
        stats={name:dict(median=statistics.median(vals),mean=statistics.mean(vals),p95=sorted(vals)[(95*rounds-1)//100],maximum=max(vals)) for name,vals in by_name.items()}
        blocks={name:[sum(vals[i:i+6]) for i in range(0,rounds,6)] for name,vals in by_name.items()}
        draws=[[rng.randrange(cycles) for _ in range(cycles)] for _ in range(20000)]
        def limits(values):
            ordered=sorted(values)
            return [ordered[499],ordered[19499]]
        for ref in ("lust","rust"):
            totals=[(sum(blocks[ref][i] for i in draw), sum(blocks["lustr"][i] for i in draw)) for draw in draws]
            stats[ref].update(reference_over_lustr=sum(blocks[ref])/sum(blocks["lustr"]),ratio95=limits([x/y for x,y in totals]),added_ms95=limits([(y-x)/rounds for x,y in totals]))
        estimates[op+"-"+phase]=stats
    (out/"summary.json").write_text(json.dumps(estimates,indent=2,sort_keys=True)+chr(10))
def src(n):
    fns=[f"fn calc{i}(x: u64) -> u64 {{ x ^ {n if i==317 else i+1000} }}" for i in range(512)]
    calls=[f"    let x = calc{i}(x);" for i in range(512)]
    return ('\n'.join(fns+["fn main() {","    let x = 0u64;"]+calls+['    println!("{}", x);',"}"])+'\n').encode()
def invoke(name,op,step,i,n):
    tdir=dirs[name]
    file=tdir/"main.rs"
    exe=tdir/"main"
    source=src(n)
    if not file.exists() or file.read_bytes()!=source:
        file.write_bytes(source)
    env=dict(os.environ,LUST_CACHE_DIR=str(tdir/"cache"),LUST_DAEMON_SOCKET=str(tdir/"s"),LUST_DAEMON_IDLE="15",LUSTR_DENY_RUST_DRIVER="1")
    for k in list(env):
        if k.startswith("CARGO_") or k in ("LUSTR_TRACE_PATH","LUSTR_WORK_PATH") or k in ("LD_LIBRARY_PATH","RUSTC","RUSTFLAGS","RUSTC_WRAPPER","RUSTC_WORKSPACE_WRAPPER","RUSTC_BOOTSTRAP","LUST_NO_CACHE","LUST_NO_DAEMON"): del env[k]
    if name=='rust':
        args=['--edition=2024','main.rs','-Cpanic=unwind','-Coverflow-checks=on','-Cdebug-assertions=on','-Cincremental=inc-'+op]
        args+=['--emit=metadata'] if op=='check' else ['-o','main']
    else:
        args=[op,'main.rs','-C','panic=unwind','-C','overflow-checks=on','-C','debug-assertions=on']
        if op=='build': args+=['-o','main']
    start=time.monotonic_ns()
    result=subprocess.run([str(executables[name]),*args],cwd=tdir,env=env,capture_output=True,timeout=30)
    ns=time.monotonic_ns()-start
    value=None
    if result.returncode==0 and op=='build':
        value=subprocess.check_output([exe],cwd=tdir,timeout=3).decode().strip()
        expected=0
        for idx in range(512): expected^=n if idx==317 else idx+1000
        assert value==str(expected),(value,expected)
    observation=dict(engine=name,operation=op,phase=step,pair=i,parameter=n,elapsed_ns=ns,status=result.returncode,value=value,source_sha256=hashlib.sha256(source).hexdigest(),args=args)
    samples.append(observation)
    print(json.dumps(observation),flush=True)
    if (result.returncode==0)!=(step!='invalid') or (step=='invalid' and (result.returncode!=1 or b'bool' not in result.stderr)):
        raise RuntimeError((name,op,step,result.stderr[:650]))
for op in ('check','build'):
    dirs={name:out/op/name for name in executables}
    for path in dirs.values(): path.mkdir(parents=True)
    for name in orders[0]: invoke(name,op,'first',-1,1317)
    for i in range(rounds):
        for name in orders[i%6]:invoke(name,op,'noop',i,1317+i)
        for name in orders[i%6]:invoke(name,op,'body',i,1318+i)
    for step,n in [('invalid','true'),('repair',1407)]:
        for name in orders[0]:invoke(name,op,step,-1,n)

summary()
