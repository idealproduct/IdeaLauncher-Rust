import defaultImage from "../assets/default-instance.svg";

export default function InstanceImage({
  icon,
  name,
}: {
  icon?: string;
  name: string;
}): React.JSX.Element {
  return (
    <img
      className="instance-image"
      src={icon || defaultImage}
      alt={`${name} 圖像`}
      loading="lazy"
      onError={(event) => {
        if (
          event.currentTarget.src !== defaultImage &&
          !event.currentTarget.src.endsWith(defaultImage)
        )
          event.currentTarget.src = defaultImage;
      }}
    />
  );
}
