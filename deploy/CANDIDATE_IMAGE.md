# Forge candidate поверх исходного runtime

deploy/candidate.py и deploy/Dockerfile.candidate — owner packaging для точных
default-feature cicd-server, forge-runner и forge-quiesce из c0dab5e25cd221e8519ab2cd7b914a5e38ebd4fe.
SDK остаётся 2ad0834d06d3aa703fa1791a932bfc76650c8e42. Это source/build contract;
image и actual application runtime этим документом не квалифицированы.

Исходный runtime:
relevanter-dev.acm-ai.ru/pdlc-test/cicd-backend@sha256:0326e934c13a27aea1fb4364cfd9f21a8bcb61755e2c42a280069af555b10f9a,
OCI config sha256:60dd9aa3dd890ee3f66bc26e1d9ceee819d8d61597f56de9472c1b2cacf53e0b.
Raw OCI config читается private, проверяются User=cicd, пустой Entrypoint и
Cmd=/usr/local/bin/cicd-server. Dockerfile наследует Cmd, libraries, tools и
migrations. Root применяется только в build layer для COPY четырёх ELF;
в конце возвращается USER cicd. Runtime не получает новые privileges/socket.

## Private input и context

Input schema_version=1, kind=forge/compiled-candidate-input/v1 содержит:

- source_repository: canonical Forge Git repository с immutable c0 objects;
- sdk_repository: canonical Base Git repository с immutable SDK 2ad objects;
- compile, source, compiler_command, compiler_native, base_config: raw refs
  {path,sha256} на существующие private files;
- crane: {archive:{path,sha256},binary:{path,sha256},proof:{path,sha256}}.

Compile inputs: qa/forge-final-compile-8b4684d2-20261023/
compile-native-source.private.json, source.safe.json, app-command.private.json,
app-native.safe.json. Base config:
qa/forge-old-runtime-required-tool-20261023/base-oci-config.private.json.
Public artifact/safe files при необходимости копируются owner без изменения
bytes в private 0600 files под private parent; SHA остаётся raw SHA исходника.
Нельзя включать OCI config/env, HOME, registry credentials или receipts в context.

Prepare читает exact compiler argv: offline/locked default-feature cargo build
трёх bins, compiler config digest db2cd5939e8ad5b9a320b7d0ab43556648c0276a14f058c5b730573215965c7c.
Native compiler receipt обязан показывать native/client exit0 и no OOM.
Actual readonly app/SDK snapshots берутся из зафиксированных compiler mounts,
tracked non-test compiler input bytes сравниваются с immutable Git blobs.
External migrations не являются default-feature ELF compile input: их raw bytes
не нормализуются и не подменяются Git LF. Manifest сохраняет raw snapshot SQL
hashes; build verifier обязан подтвердить тот же полный каталог в inherited
/app/migrations. Несовпадение raw SQL/checksum даёт build HOLD. Test cohort SHA
не подменяет application SHA: application остаётся c0, даже если test-only
driver собран из отдельного checkpoint. Не выполняются Cargo/Git fetch/build.

Exact ELF hashes:

| Binary | SHA256 |
| --- | --- |
| cicd-server | f5a83e8ca2bf22818823571868426cff0bb8e070784d3ceb3c36ef426551fea3 |
| forge-runner | 6f94deae41e5eb9250421874ed8c5ff43fb306f611365f4b7a03d049c87a73f5 |
| forge-quiesce | 9960972fdd0796488b28a5db74ab8c49cf04c33b3e27c29d7e30d5ef5adc1785 |

Вызов prepare: python3 deploy/candidate.py prepare --input PRIVATE_INPUT
--input-sha256 RAW_SHA --output NEW_PRIVATE_CONTEXT. Partial/existing context
не переиспользуется. Context содержит только bin/{три ELF,crane}, candidate.json,
candidate.py и Dockerfile.candidate. ELF имеют mode0555. Manifest не содержит
credentials/raw compiler environment; хранит selected hashes и UNQUALIFIED flags.

Owner build использует этот context, Dockerfile.candidate и build arg
FORGE_RUNTIME_IMAGE с точной ссылкой выше. Во время build stdlib verifier
проверяет четыре installed ELF/modes и полный неизменённый migrations catalog.
Build не запускает сервер, runner, private control, SQL или сеть.

## Нормальная зависимость crane

c0 execution/kubernetes.rs::resolve_image вызывает crane для tag → digest.
runner_kubernetes.rs/workspace_deploy используют manifest/config readback.
При точном @sha256 ordinary image resolve_image не обращается к crane; это
не основание ограничивать продукт только такими pipeline images.

Owner подтвердил отсутствие crane в old runtime. Поэтому recipe добавляет
существующий проверенный v0.20.6 ELF из
qa/registry-publisher-preparation-20261023/. Никаких downloads/package installs:

- archive go-containerregistry-v0.20.6.tar.gz:
  c1d593d01551f2c9a3df5ca0a0be4385a839bd9b86d4a76e18d7b17d16559127;
- selected regular archive member crane и extracted ELF:
  37bb5678107d75ef368793655ac8a6885d984733a1d5696150207ed3befd3ed3;
- tool.safe.json: VERIFIED_PINNED_TOOL, version0.20.6, exact archive/binary hashes.

Проверка читает bounded archive в памяти, сверяет единственный member crane
побайтно; остальные release tools не копирует. Pin сверяется с c0-owned
backend/Dockerfile. Этот dependency не включает deferred image-builder domain.

## Открытые owner gates

Source tests используют synthetic ELF/files и временные Git repositories,
без compiler, Docker, Kubernetes или network. Native compiler receipts не
объявляют app-native PASS: предыдущий external attempt отказал на fixture
Git auth, исправление driver отдельно. Prepare не требует выдуманный native PASS.

Owner должен на фактическом построенном image проверить image config/rootfs,
inherited User/Cmd/Entrypoint, loader dependencies трёх ELF, crane version0.20.6,
original Docker/Compose tools и migration bytes. Затем нужны реальные current CI
success/cancel/artifact/ACK/cleanup и custody/restart checks в обоих режимах.
SSO, provider, actual application startup и Kubernetes/Compose qualification
остаются false до соответствующей native приёмки. Pins и схемы БД не меняются.
