import { Tabs } from "antd";
import PlaytimePanel from "../components/PlaytimePanel";
import ScreenshotWall from "../components/ScreenshotWall";

export default function Journal(): React.JSX.Element {
  return (
    <main className="launcher-page">
      <header data-adaptive-tone>
        <h1 className="journal-title">遊玩紀錄</h1>
        <p className="page-description">你玩了多久，以及一路上拍下的畫面。</p>
      </header>
      <Tabs
        destroyOnHidden
        items={[
          { key: "playtime", label: "遊玩統計", children: <PlaytimePanel /> },
          { key: "shots", label: "截圖牆", children: <ScreenshotWall /> },
        ]}
      />
    </main>
  );
}
