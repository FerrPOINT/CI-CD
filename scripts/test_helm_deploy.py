"""Scoped client contract checks; real Helm/API qualification is separate."""
import copy
import base64
from contextlib import contextmanager
import hashlib
import io
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
import helm_deploy as deploy


class HelmCustody(unittest.TestCase):
    def setUp(self):
        self.offer={key:key for key in ("environmentId","deploymentId","pipelineId",
            "jobId","attemptId","leaseId")}
        self.offer.update(generation=2,sourceCommit="a"*40,pipelineOrder=12,
            target={"cluster":"pdlc","namespace":"app-dev","release":"app",
                "chart":"chart","values":[],"health_url":"https://app.test/health"},
            images={"images.web":{"imageRef":"registry.test/app@sha256:"+"b"*64}})
        self.target=type("Target",(),{"grant":{"namespace":"app-dev","release":"app"}})()

    @contextmanager
    def workspace(self):
        previous=Path.cwd()
        with tempfile.TemporaryDirectory() as path:
            os.chdir(path)
            try:yield Path(path)
            finally:os.chdir(previous)

    def test_target_reads_rotated_projected_credential_and_rejects_embedded_token(self):
        ca = b"fixture-ca"
        grant = {"environmentId": "env", "cluster": "pdlc", "namespace": "app-dev",
                 "namespaceUid": "namespace-uid", "release": "app",
                 "clusterCaSha256": hashlib.sha256(ca).hexdigest()}
        with self.workspace() as root:
            token = root / "token"
            token.write_text("first-credential")
            target_path = root / "target.json"
            config = {"current-context": "app", "contexts": [{"name": "app", "context": {
                "cluster": "cluster", "user": "deployer", "namespace": "app-dev"}}],
                "clusters": [{"name": "cluster", "cluster": {"server": "https://api.test",
                "certificate-authority-data": base64.b64encode(ca).decode()}}],
                "users": [{"name": "deployer", "user": {"tokenFile": str(token)}}]}
            target_path.write_text(json.dumps({"schema": "forge/helm-target/v1", **grant,
                                               "kubeconfig": config}))
            with patch.object(deploy, "TOKEN_FILE", token), \
                 patch.object(deploy.ssl, "create_default_context"), \
                 patch.object(deploy.urllib.request, "build_opener") as opener:
                credentials = []

                def read(request, timeout):
                    credentials.append(request.get_header("Authorization"))
                    return io.BytesIO(b'{"metadata":{"uid":"namespace-uid"}}')

                opener.return_value.open.side_effect = read
                target = deploy.Target(target_path, grant)
                token.write_text("second-credential")
                target.api("/api/v1/namespaces/app-dev")
                self.assertEqual(credentials, ["Bearer first-credential", "Bearer second-credential"])
                config["users"][0]["user"] = {"token": "expired-embedded-credential"}
                target_path.write_text(json.dumps({"schema": "forge/helm-target/v1", **grant,
                                                   "kubeconfig": config}))
                with self.assertRaisesRegex(ValueError, "authentication provider"):
                    deploy.Target(target_path, grant)

    def test_absent_release_after_possible_submission_is_unknown(self):
        with self.workspace(),patch.object(deploy,"release",return_value=None):
            self.assertEqual(deploy.readback(self.target,None,self.offer)["phase"],"no-effect")
            deploy.effect_marker(self.offer,create=True)
            self.assertEqual(deploy.readback(self.target,None,self.offer)["phase"],"held")
            foreign=copy.deepcopy(self.offer);foreign["generation"]+=1
            with self.assertRaises(ValueError):
                deploy.effect_marker(foreign)

    def test_marker_rejects_repository_symlink(self):
        with self.workspace() as root:
            (root/"other").write_text("{}")
            (root/".forge-helm-effect.json").symlink_to(root/"other")
            with self.assertRaises(ValueError):
                deploy.effect_marker(self.offer,create=True)

    def test_exact_retry_reads_current_release_without_second_upgrade(self):
        current={"version":3,"info":{"status":"deployed"},
                 "observedValues":{"_forge":deploy.image_values(self.offer)["_forge"]}}
        with self.workspace() as root,patch.object(deploy,"release",return_value=current),\
             patch.object(deploy.subprocess,"check_output",return_value="a"*40),\
             patch.object(deploy,"readback",return_value={"phase":"deployed"}) as readback,\
             patch.object(deploy,"helm") as helm:
            self.assertEqual(deploy.apply(self.target,None,self.offer,root)["phase"],"deployed")
            helm.assert_not_called();readback.assert_called_once()

    def test_older_pipeline_and_unowned_releases_are_rejected_before_writes(self):
        for metadata in (None,{"pipelineOrder":13}):
            current={"version":3,"info":{"status":"deployed"},
                     "observedValues":{} if metadata is None else {"_forge":metadata}}
            with self.workspace() as root,patch.object(deploy,"release",return_value=current),\
                 patch.object(deploy.subprocess,"check_output",return_value="a"*40),\
                 patch.object(deploy,"helm") as helm:
                with self.assertRaises(ValueError):
                    deploy.apply(self.target,None,self.offer,root)
                helm.assert_not_called()

    def test_initial_workspace_release_requires_matching_creator_receipt(self):
        self.target.grant["namespaceUid"] = "uid"
        self.offer["workspaceBootstrap"] = {
            "namespaceUid": "uid", "reservationId": "reservation", "revision": 1, "release": "app",
        }
        current = {"version": 1, "info": {"status": "deployed", "description": "forge-workspace:reservation"},
                   "observedValues": {}}
        with self.workspace() as root, patch.object(deploy, "release", return_value=current), \
             patch.object(deploy.subprocess, "check_output", return_value="a"*40), \
             patch.object(deploy, "portable", return_value=root), \
             patch.object(deploy, "helm") as helm, patch.object(deploy, "validate_manifest"), \
             patch.object(deploy, "effect_marker"), \
             patch.object(deploy, "readback", return_value={"phase": "deployed"}):
            helm.return_value.returncode = 0
            self.assertEqual(deploy.apply(self.target, None, self.offer, root)["phase"], "deployed")
            self.assertEqual(helm.call_count, 2)
            helm.reset_mock()
            for key, value in [("namespaceUid", "foreign"), ("revision", 2), ("reservationId", "other")]:
                foreign = copy.deepcopy(self.offer)
                foreign["workspaceBootstrap"][key] = value
                with self.assertRaisesRegex(ValueError, "unowned Helm release"):
                    deploy.apply(self.target, None, foreign, root)
            helm.assert_not_called()

    def test_repository_paths_reject_escape_but_allow_nested_chart(self):
        with self.workspace() as root:
            (root/"deploy/chart").mkdir(parents=True)
            self.assertEqual(deploy.portable(root,"deploy/chart"),root/"deploy/chart")
            (root/"link").symlink_to("/etc")
            for path in ("../elsewhere","/etc","link/passwd","-option","C:/chart"):
                with self.assertRaises((ValueError,FileNotFoundError)):
                    deploy.portable(root,path)

    def test_chart_cannot_add_hooks_cluster_authority_or_public_routes(self):
        valid={"apiVersion":"v1","kind":"Service","metadata":{"name":"app"},
               "spec":{"type":"ClusterIP","ports":[{"port":80}]}}
        deploy.validate_manifest(json.dumps(valid),"app-dev")
        for value in [
            {**valid,"metadata":{"name":"app","namespace":"other"}},
            {**valid,"metadata":{"name":"app","annotations":{"helm.sh/hook":"pre-install"}}},
            {**valid,"kind":"ClusterRole"},
            {**valid,"kind":"Ingress"},
            {**valid,"spec":{"type":"NodePort"}},
        ]:
            with self.assertRaises(ValueError):
                deploy.validate_manifest(json.dumps(value),"app-dev")

    def test_failed_health_never_becomes_successful_deployment(self):
        current={"version":3,"info":{"status":"deployed"},
                 "observedValues":{"_forge":deploy.image_values(self.offer)["_forge"]}}
        with self.workspace(),patch.object(deploy,"release",return_value=current),\
             patch.object(deploy,"observed_images"),\
             patch.object(deploy,"application_http",side_effect=ValueError("not ready")):
            observed=deploy.readback(self.target,None,self.offer)
            self.assertEqual(observed,{"phase":"failed","releaseRevision":3})
            self.assertNotIn("receipt",observed)

    def test_private_health_requires_a_release_owned_cluster_ip(self):
        self.offer["target"]["health_url"] = "/health"
        self.target.grant.update(environmentId=self.offer["environmentId"], cluster="pdlc")
        self.target.health_service = None
        with self.assertRaisesRegex(ValueError, "requires an operator health service"):
            deploy.verify_offer(self.offer, self.target)

        self.target.health_service = {"name": "app", "port": 80, "path": "/health"}
        self.target.api = lambda _: {
            "metadata": {"annotations": {
                "meta.helm.sh/release-name": "app",
                "meta.helm.sh/release-namespace": "app-dev",
            }},
            "spec": {"type": "ClusterIP", "ports": [{"port": 80}], "clusterIP": "10.43.0.8"},
        }
        deploy.verify_offer(self.offer, self.target)
        with patch.object(deploy.urllib.request, "build_opener") as build_opener:
            build_opener.return_value.open.return_value.__enter__.return_value.status = 200
            self.assertEqual(deploy.application_http(self.target, self.offer), (200, "cluster-service-http"))
            request = build_opener.return_value.open.call_args.args[0]
            self.assertEqual(request.full_url, "http://10.43.0.8:80/health")
            self.assertNotIn("Authorization", request.headers)

    def test_receipt_identifies_the_original_publication_pipeline(self):
        self.offer["sourcePipelineId"] = "publication"
        self.target.grant.update(cluster="pdlc", namespaceUid="namespace-uid")
        current = {"version": 3, "info": {"status": "deployed"},
                   "observedValues": {"_forge": deploy.image_values(self.offer)["_forge"]}}
        with patch.object(deploy, "release", return_value=current), \
             patch.object(deploy, "observed_images"), \
             patch.object(deploy, "application_http", return_value=(200, "cluster-service-http")):
            receipt = deploy.readback(self.target, None, self.offer)["receipt"]
        self.assertEqual(receipt["sourcePipelineId"], "publication")
        self.assertEqual(receipt["pipelineId"], self.offer["pipelineId"])

if __name__=="__main__":
    unittest.main()
