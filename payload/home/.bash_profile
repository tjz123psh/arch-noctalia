#
# ~/.bash_profile
#
[[ -f ~/.bashrc ]] && . ~/.bashrc

# 注：旧的 tty1「exec niri」自动启动已移除 —— 它会截胡 greetd→niri-session，
# 使 graphical-session.target 不激活、xdg-desktop-portal-gnome 起不来（录屏/共享失效）。


# Java 默认 JDK（bash 里跑的编译/构建工具用这个）
export JAVA_HOME=/usr/lib/jvm/java-21-openjdk
