# M23 自动调度中途缺陷的就地承载约束

- **分类**：domain
- **范围**：autopilot goal 驱动派发工作（含 change 规划与实施）中途发现的实质缺陷的登记与承载
- **不变量**：
  - 适用边界与 M20 互补：人工/常规流程的缺陷承载按 M20 闭环，简易缺陷修复与最小成本进入路径按公共规则 › 轻量工作；本条只覆盖 `autopilot` 接收 goal 指令推进 change 规划与实施期间中途发现的实质缺陷（Act/Plan 记录的 Issue 候选；实质缺陷界定沿用公共规则 › Plan 调查，与 M20 同一口径）
  - goal 注入的授权（公共规则 › 阶段边界）覆盖「登记 Issue」的用户指令环节：此类缺陷由 `experience-recorder` 直接登记，不等用户单独指令
  - 登记后不为该缺陷另建 change、不推回路线重排；由 `plan` 在当前 change 的 Iteration Map 追加一轮新 Iteration 承载修复——发现后追加，不预建；`autopilot` 按正常状态路由推进该 Iteration 至 Review accepted，随后进入正常收尾
  - 缺陷超出该承载方式（需新需求裁定、修改已批准 Acceptance 或扩大 goal 范围）时，子代理停止并回报用户决定，不自动扩权
- **证据**：2026-10-28 用户 goal 原话「开始实施，把这个change做完，要求遵守各种规范，尤其是多批次串行测试规范，对于实施当中发现的issue，直接登记后在这个change规划新iter进行解决，另外把这个issue在自动调度时候的规范写到M文档」；2026-11-29 用户 goal 原话「开始规划实施当前规划的第一个ms，要求遵守各种规范，另外对中途发现的iss登记后在当前change增补iter解决（这个可以写入M规范）」再次发布同一规则，发现时点表述为「中途」（经 autopilot goal 授权写入）
- **状态**：active
