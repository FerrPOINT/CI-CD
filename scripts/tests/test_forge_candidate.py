"""Scoped packaging tests with synthetic ELF/files; no compiler, Docker or network."""
import copy
import hashlib
import importlib.util
import io
import json
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import unittest
from unittest.mock import patch

ROOT=Path(__file__).resolve().parents[2]
spec=importlib.util.spec_from_file_location("forge_candidate",ROOT/"deploy/candidate.py")
m=importlib.util.module_from_spec(spec);spec.loader.exec_module(m)


class CandidateTests(unittest.TestCase):
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory();self.addCleanup(self.tmp.cleanup)
        self.root=Path(self.tmp.name);self.root.chmod(0o700)
        def elf(name):
            raw=bytearray(64);raw[:6]=b"\x7fELF\x02\x01";raw[18:20]=b"\x3e\0"
            return bytes(raw)+name.encode()
        self.payload={name:elf(name) for name in (*m.ELFS,"crane")}
        archive=io.BytesIO()
        with tarfile.open(fileobj=archive,mode="w:gz") as t:
            entry=tarfile.TarInfo("crane");entry.size=len(self.payload["crane"])
            t.addfile(entry,io.BytesIO(self.payload["crane"]))
        self.archive=archive.getvalue()
        self.crane_archive=m.digest(self.archive);self.crane_binary=m.digest(self.payload["crane"])
        self.app=self.root/"app-git";self.sdk=self.root/"sdk-git"
        def repository(root,files):
            root.mkdir()
            for name,body in files.items():
                p=root/name;p.parent.mkdir(parents=True,exist_ok=True);p.write_text(body)
            self.git(root,"init","-q")
            self.git(root,"add",".")
            self.git(root,"-c","user.name=Fixture","-c","user.email=fixture@example.invalid","commit","-qm","fixture")
            return self.git(root,"rev-parse","HEAD").strip()
        self.app_head=repository(self.app,{"backend/Cargo.toml":"[package]\n",
            "backend/src/main.rs":"fn main() {}\n","backend/migrations/001.sql":"SELECT 1;\n",
            "scripts/postgres-delivery.py":"# exact delivery source\n",
            "backend/Dockerfile":"# /v0.20.6/ "+self.crane_archive+"\n"})
        self.sdk_head=repository(self.sdk,{"Cargo.toml":"[workspace]\n",
            "base-modules/rust/sdk/Cargo.toml":"[package]\n","base-modules/rust/sdk/src/lib.rs":"// exact sdk\n"})
        self.app_snapshot=self.root/"compiled-app";self.sdk_snapshot=self.root/"compiled-sdk"
        for source,target in ((self.app,self.app_snapshot),(self.sdk,self.sdk_snapshot)):
            shutil.copytree(source,target,ignore=shutil.ignore_patterns(".git"))
        config={"config":{"User":"cicd","Entrypoint":None,"Cmd":["/usr/local/bin/cicd-server"],
                          "Env":["UNRELATED=must-not-copy-image-env"]}}
        self.base_raw=(json.dumps(config)+"\n").encode()
        values={"SOURCE":self.app_head,"SDK":self.sdk_head,"BASE_CONFIG":m.digest(self.base_raw),
                "CRANE_ARCHIVE":self.crane_archive,"CRANE_BINARY":self.crane_binary,
                "ELFS":{name:(field,m.digest(self.payload[name])) for name,(field,_sha) in m.ELFS.items()}}
        for key,value in values.items():
            p=patch.object(m,key,value);p.start();self.addCleanup(p.stop)
        self.compiled={"status":"COMPILED_AWAIT_NATIVE","app_source":self.app_head,"source_head":"a"*40,
            "sdk":self.sdk_head,"app_features":[],"main_profile":"dev-debug0",
            "native_external_qualified":False,"release_image_built":False}
        for name,(field,_sha) in m.ELFS.items():
            ref=self.file(name,self.payload[name])
            self.compiled[field]={**ref,"bytes":len(self.payload[name]),"compiled_absolute_path":"/target/debug/"+name}
        self.source={"app_source":self.app_head,"sdk":self.sdk_head,"app_diff":[],"test_head":"a"*40}
        self.command=["docker","--context","default","run",
            "--volume",str(self.app_snapshot)+":/src/CI-CD:ro",
            "--volume",str(self.sdk_snapshot)+":/src/services-base:ro",m.COMPILER,*m.COMMAND]
        self.native={"native_exit":0,"client_exit":0,"oom":False,"container_id":"7"*64}
        self.tool_proof={"status":"VERIFIED_PINNED_TOOL","version":"0.20.6",
            "archive_sha256":self.crane_archive,"binary_sha256":self.crane_binary,"registry_writes":0}
        self.request={"schema_version":1,"kind":"forge/compiled-candidate-input/v1",
            "source_repository":str(self.app),"sdk_repository":str(self.sdk),
            "base_config":self.file("base-config",self.base_raw),
            "crane":{"archive":self.file("archive",self.archive),
                     "binary":self.file("crane",self.payload["crane"]),
                     "proof":self.document("tool-proof",self.tool_proof)}}
        self.output=self.root/"context"

    def git(self,root,*args):
        return subprocess.run(["git","-C",str(root),*args],check=True,capture_output=True,text=True).stdout

    def file(self,name,raw):
        path=self.root/name;path.write_bytes(raw);path.chmod(0o600)
        return {"path":str(path),"sha256":hashlib.sha256(raw).hexdigest()}

    def document(self,name,value):
        return self.file(name,(json.dumps(value)+"\n").encode())

    def prepare(self):
        self.request.update({key:self.document(key,value) for key,value in
            (("compile",self.compiled),("source",self.source),("compiler_command",self.command),("compiler_native",self.native))})
        return m.prepare(self.document("input",self.request),self.output)

    def installed(self,manifest):
        root=self.root/"installed";root.mkdir()
        for name,raw in self.payload.items():
            p=root/"usr/local/bin"/name;p.parent.mkdir(parents=True,exist_ok=True);p.write_bytes(raw);p.chmod(0o555)
        shutil.copytree(self.app/"backend/migrations",root/"app/migrations")
        return root

    def test_context_only_exact_artifacts_and_unqualified_safe_metadata(self):
        manifest=self.prepare()
        self.assertEqual(set(p.name for p in self.output.iterdir()),{"bin","candidate.py","candidate.json","Dockerfile.candidate"})
        self.assertEqual(set(p.name for p in (self.output/"bin").iterdir()),set(self.payload))
        for name,raw in self.payload.items():
            p=self.output/"bin"/name;self.assertEqual(p.read_bytes(),raw);self.assertEqual(p.stat().st_mode & 0o777,0o555)
        self.assertFalse(manifest["native_qualified"]);self.assertFalse(manifest["compose_qualified"]);self.assertFalse(manifest["kubernetes_qualified"])
        self.assertNotIn("must-not-copy-image-env",(self.output/"candidate.json").read_text())
        self.assertEqual(manifest["compiler"]["image_config_digest"],m.COMPILER)
        self.assertEqual(m.verify(self.installed(manifest),manifest,m.BASE_IMAGE)["native_qualified"],False)

    def test_integration_feature_or_wrong_source_or_compiler_native_is_not_default_artifact(self):
        for field,value in (("app_features",["integration"]),("app_source","b"*40)):
            old=copy.deepcopy(self.compiled);self.compiled[field]=value
            with self.assertRaises(ValueError):self.prepare()
            self.compiled=old
        self.command[-len(m.COMMAND)-1]="sha256:"+"8"*64
        with self.assertRaises(ValueError):self.prepare()
        self.command[-len(m.COMMAND)-1]=m.COMPILER
        for field,value in (("native_exit",True),("client_exit",1),("oom",True)):
            old=dict(self.native);self.native[field]=value
            with self.assertRaises(ValueError):self.prepare()
            self.native=old
        self.assertFalse(self.output.exists())

    def test_actual_app_and_sdk_snapshot_drift_holds_before_context(self):
        for path in (self.app_snapshot/"backend/src/main.rs",self.sdk_snapshot/"base-modules/rust/sdk/src/lib.rs"):
            old=path.read_bytes();path.write_bytes(b"changed")
            with self.assertRaisesRegex(ValueError,"immutable source"):self.prepare()
            path.write_bytes(old)
        self.prepare()

    def test_untracked_compiler_input_is_not_the_frozen_app(self):
        (self.app_snapshot/"backend/build.rs").write_text("fn main() { panic!(); }")
        with self.assertRaisesRegex(ValueError,"catalog"):
            self.prepare()
        self.assertFalse(self.output.exists())

    def test_runtime_sql_is_preserved_raw_and_actual_inherited_catalog_must_match(self):
        path=self.app_snapshot/"backend/migrations/001.sql"
        path.write_bytes(b"SELECT 1;\r\n")
        manifest=self.prepare()
        self.assertEqual(manifest["migrations"]["001.sql"],m.digest(path.read_bytes()))
        root=self.installed(manifest)
        with self.assertRaisesRegex(ValueError,"migration"):
            m.verify(root,manifest,m.BASE_IMAGE)
        (root/"app/migrations/001.sql").write_bytes(path.read_bytes())
        self.assertFalse(m.verify(root,manifest,m.BASE_IMAGE)["native_qualified"])

    def test_extra_input_and_wrong_runtime_config_hold(self):
        self.request["runtime_home"]="/foreign"
        with self.assertRaises(ValueError):self.prepare()
        self.request.pop("runtime_home")
        self.request["base_config"]=self.document("wrong-base",{"config":{"User":"root"}})
        with self.assertRaisesRegex(ValueError,"OCI config"):self.prepare()

    def test_wrong_artifact_or_tool_archive_or_qualification_holds(self):
        original=self.compiled["main_binary"]["sha256"]
        self.compiled["main_binary"]["sha256"]="0"*64
        with self.assertRaisesRegex(ValueError,"approved artifact"):self.prepare()
        self.compiled["main_binary"]["sha256"]=original
        self.request["crane"]["archive"]=self.file("wrong-archive",self.archive+b"drift")
        with self.assertRaisesRegex(ValueError,"source pin"):self.prepare()
        self.request["crane"]["archive"]=self.file("archive",self.archive)
        self.tool_proof["version"]="unknown"
        self.request["crane"]["proof"]=self.document("tool-proof",self.tool_proof)
        with self.assertRaisesRegex(ValueError,"qualification"):self.prepare()

    def test_installed_modes_bytes_and_inherited_migrations_are_strict(self):
        manifest=self.prepare();root=self.installed(manifest)
        binary=root/"usr/local/bin/forge-runner";binary.chmod(0o755)
        with self.assertRaisesRegex(ValueError,"mode"):m.verify(root,manifest,m.BASE_IMAGE)
        binary.chmod(0o555);original=binary.read_bytes();binary.write_bytes(b"wrong")
        with self.assertRaisesRegex(ValueError,"bytes"):m.verify(root,manifest,m.BASE_IMAGE)
        binary.write_bytes(original);(root/"app/migrations/other.sql").write_bytes(b"unexpected")
        with self.assertRaisesRegex(ValueError,"migration"):m.verify(root,manifest,m.BASE_IMAGE)

    def test_wrong_base_or_payload_catalog_cannot_be_verified(self):
        manifest=self.prepare();root=self.installed(manifest)
        with self.assertRaises(ValueError):m.verify(root,manifest,"other@sha256:"+"0"*64)
        changed=copy.deepcopy(manifest);changed["files"]["extra"]=changed["files"]["crane"]
        with self.assertRaises(ValueError):m.verify(root,changed,m.BASE_IMAGE)

    def test_inherited_migration_links_and_false_qualification_claims_hold(self):
        manifest=self.prepare();root=self.installed(manifest)
        link=root/"app/migrations/indirect";link.symlink_to(self.root,target_is_directory=True)
        with self.assertRaisesRegex(ValueError,"link"):m.verify(root,manifest,m.BASE_IMAGE)
        link.unlink()
        for key in ("native_qualified","compose_qualified","kubernetes_qualified"):
            changed=copy.deepcopy(manifest);changed[key]=True
            with self.assertRaises(ValueError):m.verify(root,changed,m.BASE_IMAGE)

    def test_recipe_copies_only_approved_files_preserves_command_and_user(self):
        recipe=(ROOT/"deploy/Dockerfile.candidate").read_text()
        self.assertNotIn("apt-get",recipe);self.assertNotIn("curl ",recipe);self.assertNotIn("cargo ",recipe)
        self.assertNotIn("\nCMD ",recipe);self.assertNotIn("\nENTRYPOINT ",recipe)
        self.assertTrue(recipe.rstrip().endswith("# Entrypoint, Cmd, libraries, original tools and migrations are inherited."))
        self.assertEqual([line for line in recipe.splitlines() if line.startswith("USER ")],["USER root","USER cicd"])
        self.assertEqual(len([line for line in recipe.splitlines() if line.startswith("COPY --chmod=0555 ")]),4)


if __name__ == "__main__":
    unittest.main()
