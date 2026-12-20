import { HashRouter } from "react-router-dom";

import App from "@renderer/App";
import RestoreLastPage from "@renderer/components/RestoreLastPage";


export default function Router(): React.JSX.Element {
  return (
    <HashRouter>
      <App />
      <RestoreLastPage />
    </HashRouter>
  );
}