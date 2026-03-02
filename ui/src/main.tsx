import { render } from "preact";
import "./styles/tokens.css";
import "./styles/base.css";
import "./styles/shell.css";
import "./styles/screens.css";
import { App } from "./app";
import { start } from "./store";

render(<App />, document.getElementById("app")!);
void start();
