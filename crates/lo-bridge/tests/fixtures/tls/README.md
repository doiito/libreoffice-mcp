# 公开测试凭据

本目录全部CA、证书及私钥仅用于本地传输测试，使用源码公开的固定EC标量生成。禁止用于部署或加入任何系统信任库。证书有效期为2020–2099，服务端只声明127.0.0.1，测试覆盖错误主机名、错误CA和错误客户端身份。

重建：`.venv-agent/bin/python integration/osv-sandbox/tests/generate_transport_certificates.py`。测试复制到项目内单次私有目录并设置凭据权限；生产客户端不读取本目录，也不内置信任这些CA。
