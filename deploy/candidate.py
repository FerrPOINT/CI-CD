"""Package the exact compiled Forge cohort over its original pinned runtime."""
from __future__ import annotations
import argparse
import hashlib
import io
import json
import os
from pathlib import Path, PurePosixPath
import re
import stat
import subprocess
import tarfile

SOURCE = "c0dab5e25cd221e8519ab2cd7b914a5e38ebd4fe"
SDK = "2ad0834d06d3aa703fa1791a932bfc76650c8e42"
BASE_IMAGE = "relevanter-dev.acm-ai.ru/pdlc-test/cicd-backend@sha256:0326e934c13a27aea1fb4364cfd9f21a8bcb61755e2c42a280069af555b10f9a"
BASE_CONFIG = "60dd9aa3dd890ee3f66bc26e1d9ceee819d8d61597f56de9472c1b2cacf53e0b"
COMPILER = "sha256:db2cd5939e8ad5b9a320b7d0ab43556648c0276a14f058c5b730573215965c7c"
CRANE_ARCHIVE = "c1d593d01551f2c9a3df5ca0a0be4385a839bd9b86d4a76e18d7b17d16559127"
CRANE_BINARY = "37bb5678107d75ef368793655ac8a6885d984733a1d5696150207ed3befd3ed3"
ELFS = {
    "cicd-server": ("main_binary", "f5a83e8ca2bf22818823571868426cff0bb8e070784d3ceb3c36ef426551fea3"),
    "forge-runner": ("runner_binary", "6f94deae41e5eb9250421874ed8c5ff43fb306f611365f4b7a03d049c87a73f5"),
    "forge-quiesce": ("control_binary", "9960972fdd0796488b28a5db74ab8c49cf04c33b3e27c29d7e30d5ef5adc1785"),
}
COMMAND = ["cargo", "build", "--offline", "--locked", "-p", "cicd-server",
           "--bin", "cicd-server", "--bin", "forge-runner", "--bin", "forge-quiesce"]
KIND = "forge/compiled-candidate/v1"
SHA = re.compile(r"[a-f0-9]{64}")


def require(value, message):
    if not value:
        raise ValueError(message)


def digest(raw):
    return hashlib.sha256(raw).hexdigest()


def read(path, maximum=4*1024**2, *, private=False):
    path = Path(path)
    info = path.lstat()
    require(path.is_absolute() and path.resolve(strict=True) == path
            and stat.S_ISREG(info.st_mode) and info.st_nlink == 1 and info.st_size <= maximum
            and (not private or info.st_uid == os.geteuid() and not info.st_mode & 0o077
                 and not path.parent.stat().st_mode & 0o077),
            "Canonical bounded owned input required")
    raw = path.read_bytes()
    after = path.stat()
    stable = lambda s: (s.st_dev,s.st_ino,s.st_mode,s.st_nlink,s.st_size,s.st_mtime_ns,s.st_ctime_ns)
    require(len(raw) <= maximum and stable(info) == stable(after), "Input changed during read")
    return raw


def pinned(reference, maximum=4*1024**2, *, private=True):
    require(isinstance(reference, dict) and set(reference) == {"path","sha256"}
            and SHA.fullmatch(reference["sha256"]), "Exact raw reference required")
    raw = read(reference["path"], maximum, private=private)
    require(digest(raw) == reference["sha256"], "Pinned input changed")
    return raw


def document(reference):
    return json.loads(pinned(reference))


def git(repository, *args):
    root = Path(repository)
    require(root.is_absolute() and root.resolve(strict=True) == root, "Git repository alias")
    return subprocess.run(["git","-C",str(root),*args], check=True, capture_output=True).stdout


def tree(repository, revision, prefixes):
    rows = git(repository,"ls-tree","-rz",revision,"--",*prefixes).split(b"\0")
    result = {}
    for row in filter(None,rows):
        header,name = row.split(b"\t",1)
        mode,kind,blob = header.decode().split()
        name = name.decode(); path = PurePosixPath(name)
        if name.startswith("backend/tests/"):
            continue
        require(mode in ("100644","100755") and kind == "blob"
                and not path.is_absolute() and ".." not in path.parts and str(path) == name,
                "Unsupported compiled source entry")
        result[name] = blob
    require(0 < len(result) <= 4096, "Compiled source catalog incomplete")
    return result


def verify_snapshot(repository, revision, snapshot, prefixes):
    snapshot = Path(snapshot)
    require(snapshot.is_absolute() and snapshot.resolve(strict=True) == snapshot, "Compiled snapshot alias")
    # SQL is an external runtime catalog, not an input to the default-feature
    # ELF build. Its exact inherited bytes are verified separately in the image.
    rows = {name:blob for name,blob in tree(repository, revision, prefixes).items()
            if not name.startswith("backend/migrations/")}
    actual = set()
    for prefix in prefixes:
        path = snapshot/prefix
        for entry in ([path] if path.is_file() else path.rglob("*")):
            name = str(entry.relative_to(snapshot))
            if (name.startswith(("backend/tests/", "backend/migrations/"))
                    or name in ("backend/tests", "backend/migrations")):
                continue
            require(not entry.is_symlink(), "Compiled source catalog contains a link")
            if entry.is_dir():
                continue
            require(entry.is_file(), "Compiled source catalog has a special file")
            actual.add(name)
            require(len(actual) <= 4096, "Compiled source catalog exceeds bound")
    require(actual == set(rows), "Compiled source catalog has missing or unexpected inputs")
    for name,blob in rows.items():
        raw = read(snapshot/name, 8*1024**2)
        require(hashlib.sha1(b"blob "+str(len(raw)).encode()+b"\0"+raw).hexdigest() == blob,
                "Compiled application or SDK differs from immutable source")
    return rows


def elf(raw):
    require(len(raw) >= 64 and raw[:6] == b"\x7fELF\x02\x01" and raw[18:20] == b"\x3e\0",
            "Expected existing linux/amd64 ELF")


def prepare(input_reference, output):
    request = document(input_reference)
    require(set(request) == {"schema_version","kind","source_repository","sdk_repository",
        "compile","source","compiler_command","compiler_native","base_config","crane"}
        and type(request["schema_version"]) is int and request["schema_version"] == 1
        and request["kind"] == "forge/compiled-candidate-input/v1", "Unknown packaging input")
    compiled, source, command, native = (document(request[k]) for k in
                                        ("compile","source","compiler_command","compiler_native"))
    require(compiled["status"] == "COMPILED_AWAIT_NATIVE" and compiled["app_source"] == SOURCE
            and compiled["sdk"] == SDK and compiled["app_features"] == []
            and compiled["main_profile"] == "dev-debug0"
            and compiled["native_external_qualified"] is False and compiled["release_image_built"] is False
            and source["app_source"] == SOURCE and source["sdk"] == SDK and source["app_diff"] == []
            and source["test_head"] == compiled["source_head"], "Compiled cohort lineage changed")
    require(isinstance(command,list) and command[:4] == ["docker","--context","default","run"]
            and command[-len(COMMAND):] == COMMAND and command[-len(COMMAND)-1] == COMPILER,
            "Exact default-feature offline compiler command required")
    require(type(native["native_exit"]) is int and native["native_exit"] == 0
            and type(native["client_exit"]) is int and native["client_exit"] == 0 and native["oom"] is False
            and re.fullmatch(r"[a-f0-9]{64}",native["container_id"]), "Actual normal compiler exit required")
    def mount(target):
        values = [command[i+1] for i,v in enumerate(command[:-1]) if v == "--volume"
                  and command[i+1].endswith(":"+target+":ro")]
        require(len(values) == 1, "Compiler source mount is not exact")
        return values[0][:-len(":"+target+":ro")]
    app = verify_snapshot(request["source_repository"],SOURCE,mount("/src/CI-CD"),["backend","scripts"])
    sdk = verify_snapshot(request["sdk_repository"],SDK,mount("/src/services-base"),["Cargo.toml","base-modules/rust"])
    config_raw = pinned(request["base_config"])
    require(digest(config_raw) == BASE_CONFIG, "Original runtime OCI config changed")
    config = json.loads(config_raw)["config"]
    require(config.get("User") == "cicd" and config.get("Entrypoint") in (None,[])
            and config.get("Cmd") == ["/usr/local/bin/cicd-server"], "Original User/command changed")
    payload = {}
    for name,(field,expected) in ELFS.items():
        row = compiled[field]
        require(row["sha256"] == expected and row["compiled_absolute_path"] == "/target/debug/"+name,
                "Compiled ELF is not the exact approved artifact")
        raw = pinned({k:row[k] for k in ("path","sha256")},256*1024**2,private=False)
        require(row["bytes"] == len(raw), "Compiled ELF size changed")
        elf(raw); payload[name] = raw
    tool = request["crane"]
    require(set(tool) == {"archive","binary","proof"}, "Pinned existing crane inputs required")
    proof = document(tool["proof"])
    require(proof["status"] == "VERIFIED_PINNED_TOOL" and proof["version"] == "0.20.6"
            and proof["archive_sha256"] == CRANE_ARCHIVE and proof["binary_sha256"] == CRANE_BINARY
            and type(proof["registry_writes"]) is int and proof["registry_writes"] == 0,
            "Existing exact crane qualification required")
    archive = pinned(tool["archive"],64*1024**2,private=False)
    require(digest(archive) == CRANE_ARCHIVE, "Crane release archive differs from source pin")
    raw = pinned(tool["binary"],128*1024**2,private=False)
    require(digest(raw) == CRANE_BINARY, "Crane extracted artifact changed")
    with tarfile.open(fileobj=io.BytesIO(archive),mode="r:gz") as stream:
        members = stream.getmembers()
        require(len(members) <= 16 and all(m.isfile() and not PurePosixPath(m.name).is_absolute()
                and ".." not in PurePosixPath(m.name).parts for m in members), "Unknown release archive format")
        matches = [m for m in members if m.name == "crane"]
        require(len(matches) == 1 and matches[0].size == len(raw)
                and stream.extractfile(matches[0]).read(128*1024**2+1) == raw, "Release member differs from existing crane")
    dockerfile = git(request["source_repository"],"show",SOURCE+":backend/Dockerfile")
    require(CRANE_ARCHIVE.encode() in dockerfile and b"/v0.20.6/" in dockerfile,
            "Crane is not the application-owned dependency pin")
    elf(raw); payload["crane"] = raw
    migrations = {}
    for name in tree(request["source_repository"],SOURCE,["backend/migrations"]):
        raw = read(Path(mount("/src/CI-CD"))/name)
        migrations[name.removeprefix("backend/migrations/")] = digest(raw)
    manifest = {"schema_version":1,"kind":KIND,"status":"PREPARED_NATIVE_UNQUALIFIED",
        "source_head":SOURCE,"sdk_revision":SDK,
        "runtime":{"reference":BASE_IMAGE,"config_digest":"sha256:"+BASE_CONFIG,"user":"cicd",
                   "entrypoint":config.get("Entrypoint"),"cmd":config["Cmd"]},
        "compiler":{"image_config_digest":COMPILER,"command_sha256":request["compiler_command"]["sha256"],
                    "native_sha256":request["compiler_native"]["sha256"],"source_catalog_sha256":digest(json.dumps(app,sort_keys=True).encode()),
                    "sdk_catalog_sha256":digest(json.dumps(sdk,sort_keys=True).encode())},
        "compile_receipt_sha256":request["compile"]["sha256"],"source_receipt_sha256":request["source"]["sha256"],
        "files":{name:{"path":"/usr/local/bin/"+name,"sha256":digest(raw),"mode":0o555} for name,raw in payload.items()},
        "migrations":migrations,"crane":{"version":"0.20.6","archive_sha256":CRANE_ARCHIVE,
                                      "binary_sha256":CRANE_BINARY,"proof_sha256":tool["proof"]["sha256"]},
        "native_qualified":False,"compose_qualified":False,"kubernetes_qualified":False}
    output = Path(output)
    require(output.is_absolute() and output.resolve() == output and not output.exists()
            and output.parent.is_dir() and not output.parent.stat().st_mode & 0o077, "New private context required")
    output.mkdir(mode=0o700); (output/"bin").mkdir(mode=0o755)
    for name,raw in payload.items():
        path=output/"bin"/name; path.write_bytes(raw); path.chmod(0o555)
    (output/"candidate.json").write_text(json.dumps(manifest,sort_keys=True,indent=2)+"\n")
    (output/"candidate.json").chmod(0o444)
    for name in ("candidate.py","Dockerfile.candidate"):
        raw=read(Path(__file__).resolve().parent/name)
        (output/name).write_bytes(raw); (output/name).chmod(0o444)
    return manifest


def verify(root, manifest, base_image):
    require(manifest["schema_version"] == 1 and manifest["kind"] == KIND
            and manifest["source_head"] == SOURCE and manifest["sdk_revision"] == SDK
            and manifest["runtime"]["reference"] == base_image == BASE_IMAGE
            and manifest["runtime"]["config_digest"] == "sha256:"+BASE_CONFIG
            and manifest["runtime"]["user"] == "cicd" and manifest["runtime"]["entrypoint"] in (None,[])
            and manifest["runtime"]["cmd"] == ["/usr/local/bin/cicd-server"]
            and all(manifest[key] is False for key in ("native_qualified","compose_qualified","kubernetes_qualified")),
            "Installed candidate recipe changed")
    expected = {name:sha for name,(_field,sha) in ELFS.items()} | {"crane":CRANE_BINARY}
    require(set(manifest["files"]) == set(expected), "Candidate executable catalog changed")
    root=Path(root)
    for name,sha in expected.items():
        row=manifest["files"][name]
        require(row == {"path":"/usr/local/bin/"+name,"sha256":sha,"mode":0o555},
                "Candidate executable mapping changed")
        path=root/row["path"].lstrip("/")
        require(digest(read(path,256*1024**2)) == sha and stat.S_IMODE(path.stat().st_mode) == 0o555,
                "Installed candidate bytes or mode changed")
    directory=root/"app/migrations"
    actual={}
    for path in directory.rglob("*"):
        require(not path.is_symlink(), "Original migration catalog contains a link")
        if not path.is_dir():
            actual[str(path.relative_to(directory))]=digest(read(path))
    require(actual == manifest["migrations"], "Original migration catalog changed")
    return {"status":"BYTES_VERIFIED_NATIVE_UNQUALIFIED","native_qualified":False}


def main():
    parser=argparse.ArgumentParser()
    sub=parser.add_subparsers(dest="action",required=True)
    p=sub.add_parser("prepare");p.add_argument("--input",required=True);p.add_argument("--input-sha256",required=True);p.add_argument("--output",required=True)
    p=sub.add_parser("verify");p.add_argument("--manifest",required=True);p.add_argument("--root",default="/");p.add_argument("--base-image",required=True)
    args=parser.parse_args()
    if args.action == "prepare":
        result=prepare({"path":args.input,"sha256":args.input_sha256},args.output)
    else:
        result=verify(args.root,json.loads(read(Path(args.manifest),4*1024**2)),args.base_image)
    print(json.dumps({"status":result["status"],"native_qualified":False}))


if __name__ == "__main__":
    main()
