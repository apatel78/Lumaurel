import { StrictMode } from "react"
import { createRoot } from "react-dom/client"
import App from "./App"
import { ErrorScreen } from "./components/ErrorScreen"
import "./styles.css"
import "./phone.css"
import "./sidebar.css"
import "./confirm.css"

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <ErrorScreen>
      <App />
    </ErrorScreen>
  </StrictMode>,
)
