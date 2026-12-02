# 发布签名公钥

发布流水线用 ECDSA P-256 私钥签名 `SHA256SUMS` 和 `plugin.json`，生成对应的 `.sig`。本目录存放验证用的公钥。

- 文件名匹配 `*.pub.pem`，例如 `release-1.pub.pem`。
- 格式为 PEM 编码的 P-256（`prime256v1`）公钥，可用 `openssl dgst -sha256 -verify` 验证。
- 私钥（`*.key.pem`）永远不进仓库；`.gitignore` 已排除它。

## 生成密钥（项目所有者执行一次）

在可信的机器上执行，私钥写到仓库目录之外：

```sh
mkdir -p "$HOME/ratatoskr-keys" && chmod 700 "$HOME/ratatoskr-keys"
(
  umask 077
  openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:prime256v1 \
    -out "$HOME/ratatoskr-keys/ratatoskr-signing.key.pem"
)
openssl pkey -in "$HOME/ratatoskr-keys/ratatoskr-signing.key.pem" -pubout \
  -out packaging/keys/release-1.pub.pem
```

然后把私钥全文存为仓库的 Actions secret `RATATOSKR_SIGNING_KEY`（建议放在 `release` environment 下），提交 `release-1.pub.pem`。

## 用户验证下载

```sh
openssl dgst -sha256 -verify release-1.pub.pem -signature SHA256SUMS.sig SHA256SUMS
sha256sum -c --ignore-missing SHA256SUMS
```
