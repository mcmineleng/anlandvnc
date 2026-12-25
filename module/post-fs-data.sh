#!/system/bin/sh
CONF=/data/local/anlandvnc
mkdir -p $CONF
[ -f $CONF/enable.list ] || : > $CONF/enable.list
chmod 700 $CONF
