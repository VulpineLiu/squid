Squid 0.1.15

- Windows 应用卸载现在会调用应用自己的卸载程序：MSI 条目使用 `msiexec /x`，其他条目按注册表命令执行；卸载完成后自动清理残留的卸载注册表记录。
- 修复 Windows 应用列表中没有 `InstallLocation` 的条目显示 0 B、无法卸载的问题。安装目录会依次从注册表、MSI `InstallLocation`、`DisplayIcon` 和卸载程序路径推断。
- 修复 Program Files 下的应用被误判为“无权限”，导致只删除残留、应用本体仍在的问题。应用自己的卸载程序会负责提权。
- 卸载程序已经删除的文件不再被当成失败；卸载完成后自动刷新应用列表，同时保留结果摘要。
- Windows 应用图标优先使用扫描时解析到的 `DisplayIcon`、卸载程序或可执行文件，缺失图标的情况更少。
- macOS 应用卸载列表现在也显示真实应用图标。
- 应用条目的唯一键在没有 bundle id 时回退到注册表键，避免 Windows 条目互相覆盖或无法选中。

macOS 与 Windows 安装包均为未签名构建。macOS 首次打开请在访达中右键选择“打开”；Windows SmartScreen 提示时选择“更多信息” > “仍要运行”。
