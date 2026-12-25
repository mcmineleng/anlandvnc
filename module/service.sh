#!/system/bin/sh
# Magisk 后台服务：启动 anlandvnc daemon
MODDIR=${0%/*}
BIN=$MODDIR/system/bin/anlandvnc
CONF=/data/local/anlandvnc
mkdir -p $CONF
[ -f $CONF/enable.list ] || : > $CONF/enable.list
# 等 boot 完成
until [ "$(getprop sys.boot_completed)" = "1" ]; do sleep 2; done
sleep 3
# 不重复启动
if [ -S /data/tmp/anlandvnc.sock ] && kill -0 "$(cat /data/tmp/anlandvnc.pid 2>/dev/null)" 2>/dev/null; then
  exit 0
fi
export RUST_LOG=info
$BIN --daemon --config_dir=$CONF
