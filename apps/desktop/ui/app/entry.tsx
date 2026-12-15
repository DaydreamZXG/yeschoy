import React from "react";
import ReactDOM from "react-dom/client";
// i18n 要排在界面前面：有的模块一加载就取文案，晚了拿到的是键名。
import "../platform/i18n";
import "../styles/index.css";
import { startTheme } from "../platform/theme/theme";
import { App } from "./App";
import { UpdateProvider } from "../domain/update/UpdateProvider";

// 外观要在第一帧之前涂上，不然浅色的人每次打开都先看到一眼深色。
startTheme();

ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <UpdateProvider>
      <App />
    </UpdateProvider>
  </React.StrictMode>,
);
